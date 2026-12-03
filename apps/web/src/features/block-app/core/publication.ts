import { sitesOf, stringOffsets, wordOffsets } from './call-sites';

/**
 * The owner's choices when publishing an app to visitors outside the
 * workspace: which named queries they see, and which tables they may add
 * rows to, filling which columns. A published app is open to anyone with
 * the link; invite-only publishing is not offered. The server checks every
 * choice again; these functions only shape and explain them.
 */

/** One table visitors may add rows to, and the column ids they may fill. */
export type InsertChoice = {
  databaseId: string;
  tableId: string;
  columns: string[];
};

export type PublishDraft = {
  queries: string[];
  inserts: InsertChoice[];
  /** Whether it is the business's site, at the root of its domain. */
  home?: boolean;
  /** Whether search engines may index it; unset, on for the site only. */
  indexed?: boolean;
};

/** A table the app's manifest writes to, with its columns' names. */
export type WritableTable = {
  databaseId: string;
  tableId: string;
  name: string;
  columns: { id: string; name: string }[];
};

/** Why a draft cannot be published yet. */
export type DraftProblem = { kind: 'no_columns'; table: string };

/** The first thing that stops `draft` from being published, or `null`. */
export function draftProblem(
  draft: PublishDraft,
  tables: WritableTable[]
): DraftProblem | null {
  const empty = draft.inserts.find((insert) => insert.columns.length === 0);
  if (empty) {
    const table = tableOf(tables, empty);
    return { kind: 'no_columns', table: table?.name ?? '' };
  }

  return null;
}

function tableOf(tables: WritableTable[], insert: InsertChoice) {
  return tables.find(
    (table) =>
      table.databaseId === insert.databaseId && table.tableId === insert.tableId
  );
}

/** The publish request for `draft`: always public, with no invites. */
export function publishRequest(draft: PublishDraft): {
  audience: 'public';
  queries: string[];
  inserts: InsertChoice[];
  invites: string[];
  home: boolean;
  indexed: boolean;
} {
  return {
    audience: 'public',
    queries: draft.queries,
    inserts: draft.inserts,
    invites: [],
    home: draft.home ?? false,
    indexed: draft.indexed ?? draft.home ?? false,
  };
}

/** What outsiders get, by name, for the consent summary. */
export type ConsentParts = {
  queries: string[];
  inserts: { table: string; columns: string[] }[];
};

/**
 * The draft's choices by name, in the order the card lists them. A choice
 * whose table or column the owner can no longer see is left out, since the
 * summary must not claim more than the card shows.
 */
export function consentParts(
  draft: PublishDraft,
  queryNames: string[],
  tables: WritableTable[]
): ConsentParts {
  const queries = queryNames.filter((name) => draft.queries.includes(name));
  const inserts: ConsentParts['inserts'] = [];

  for (const table of tables) {
    const insert = draft.inserts.find(
      (choice) =>
        choice.databaseId === table.databaseId &&
        choice.tableId === table.tableId
    );
    if (!insert) continue;

    const columns = table.columns
      .filter((column) => insert.columns.includes(column.id))
      .map((column) => column.name);
    inserts.push({ table: table.name, columns });
  }

  return { queries, inserts };
}

/**
 * The `workspace` calls the published runtime answers for visitors. `me`
 * answers `null`, since a visitor is never a workspace person; `runAction`
 * runs only an action `visitorActionRefusal` passes.
 */
export const PUBLISHED_CALLS = [
  'runQuery',
  'addRow',
  'toast',
  'me',
  'runAction',
] as const;

/**
 * `workspace` helpers that run inside the frame and reach nothing. The
 * published runtime answers `page` and `navigate` itself, with real
 * addresses.
 */
export const FRAME_HELPERS = [
  'formatDate',
  'today',
  'page',
  'navigate',
] as const;

/**
 * The `workspace` calls the published runtime does not answer: there they
 * reject with an Error whose `code` is `'not_available'`. Mirrors
 * `crates/app_publishing/src/domain/visitor_reach.rs`; change both together.
 *
 * The published runtime (`sites/published-apps/_app/shell.js` in the
 * `amalgament-publish` repository) defines every method the workspace's own
 * frame offers (`SDK_PRELUDE` in `srcdoc.ts`): each is in `PUBLISHED_CALLS`,
 * `FRAME_HELPERS` or this list, so an app never meets `is not a function`.
 * A new SDK method goes in one of the three, and in that runtime, together.
 */
export const UNAVAILABLE_CALLS = [
  'readRows',
  'updateRow',
  'listTasks',
  'createTask',
  'listContacts',
  'listCompanies',
  'showFile',
  'download',
  'print',
  'createDocument',
  'copyText',
] as const;

export type UnavailableCall = (typeof UNAVAILABLE_CALLS)[number];

/**
 * Why visitors can't run one of the app's named actions. Mirrors
 * `ActionRefusal` in `crates/app_publishing/src/domain/visitor_actions.rs`.
 */
export type ActionRefusal =
  | 'notDeclared'
  | 'notAnAdd'
  | 'tableNotGranted'
  | 'columnNotGranted'
  | 'writesViewer';

/** A named action the code runs that visitors can't, and why. */
export type ActionGap = { name: string; refusal: ActionRefusal };

/** One thing visitors won't get, and the handlers and functions it is in. */
export type GapUse = { call: string; sites: string[] };

/** What visitors won't get from an app's code, with the owner's choices. */
export type VisitorGaps = {
  calls: UnavailableCall[];
  queriesNotChosen: string[];
  actionsNotAvailable: ActionGap[];
  /** Where each of the above is used, in the order above. */
  uses: GapUse[];
};

/** Whether a fixed value stands for the person who pressed the button. */
function isViewerValue(value: unknown): boolean {
  if (typeof value !== 'object' || value === null) return false;
  const viewer = (value as { viewer?: unknown }).viewer;
  return viewer === 'user' || viewer === 'name' || viewer === 'email';
}

/**
 * Why visitors can't run `action` with these inserts, or `null` when they
 * can: only a row add to a granted table, filling granted columns, with no
 * "who did this" value. The server decides again (`visitor_actions.rs`).
 */
export function visitorActionRefusal(
  action: WritingAction,
  inserts: InsertChoice[]
): ActionRefusal | null {
  if (action.kind !== 'addRow') return 'notAnAdd';

  const grant = inserts.find(
    (insert) =>
      insert.databaseId.toLowerCase() === action.databaseId?.toLowerCase() &&
      insert.tableId.toLowerCase() === action.tableId?.toLowerCase()
  );
  if (!grant) return 'tableNotGranted';

  const granted = new Set(grant.columns.map((column) => column.toLowerCase()));
  const cells = [...(action.inputs ?? []), ...(action.fixed ?? [])];
  const ungranted = cells.some(
    (cell) => !cell.columnId || !granted.has(cell.columnId.toLowerCase())
  );
  if (ungranted) return 'columnNotGranted';

  if ((action.fixed ?? []).some((fixed) => isViewerValue(fixed.value)))
    return 'writesViewer';

  return null;
}

/** Whether `js` names `text` as a string in any quote. */
function namesString(js: string, text: string): boolean {
  return ["'", '"', '`'].some((quote) =>
    js.includes(`${quote}${text}${quote}`)
  );
}

/**
 * The calls `js` makes that visitors can't use, and the named queries it
 * runs that the owner has not ticked. A plain text search, so a name in a
 * comment counts too: it only warns.
 */
export function visitorGaps(
  js: string,
  queryNames: string[],
  chosen: string[],
  actions: readonly WritingAction[] = [],
  inserts: InsertChoice[] = []
): VisitorGaps {
  const calls = UNAVAILABLE_CALLS.filter((call) =>
    new RegExp(`(^|[^A-Za-z0-9_$])${call}($|[^A-Za-z0-9_$])`).test(js)
  );
  const queriesNotChosen = queryNames.filter(
    (name) => !chosen.includes(name) && namesString(js, name)
  );
  const actionsNotAvailable: ActionGap[] = [];
  for (const action of actions) {
    if (!action.name || !namesString(js, action.name)) continue;
    const refusal = visitorActionRefusal(action, inserts);
    if (refusal) actionsNotAvailable.push({ name: action.name, refusal });
  }
  const uses: GapUse[] = [
    ...calls.map((call) => ({
      call: `workspace.${call}`,
      sites: sitesOf(js, wordOffsets(js, call)),
    })),
    ...actionsNotAvailable.map((gap) => ({
      call: `workspace.runAction('${gap.name}')`,
      sites: sitesOf(js, stringOffsets(js, gap.name)),
    })),
    ...queriesNotChosen.map((query) => ({
      call: `workspace.runQuery('${query}')`,
      sites: sitesOf(js, stringOffsets(js, query)),
    })),
  ];
  return { calls, queriesNotChosen, actionsNotAvailable, uses };
}

/** A version someone other than the owner saved, and who. */
export type ChangedVersion = { version: number; authorId: string };

/**
 * The versions after `after` (every one when the app is not published yet)
 * through `through` that someone other than `ownerId` saved, oldest first:
 * what publishing now puts live that the owner did not write. A notice,
 * never a block. The server's `changed_by` is the same rule.
 */
export function changedVersions(
  versions: { version: number; createdBy: string }[],
  ownerId: string,
  after: number | undefined,
  through: number
): ChangedVersion[] {
  return versions
    .filter(
      (entry) =>
        entry.version > (after ?? 0) &&
        entry.version <= through &&
        entry.createdBy !== ownerId
    )
    .map((entry) => ({ version: entry.version, authorId: entry.createdBy }))
    .sort((a, b) => a.version - b.version);
}

/** A person's first and last name, never an email; `undefined` for none. */
export function personName(
  name: { first_name?: string | null; last_name?: string | null } | undefined
): string | undefined {
  const parts = [name?.first_name, name?.last_name]
    .map((part) => part?.trim() ?? '')
    .filter((part) => part.length > 0 && part !== 'N/A');
  return parts.length > 0 ? parts.join(' ') : undefined;
}

/** Flip `name` in the draft's visible queries. */
export function toggleQuery(queries: string[], name: string): string[] {
  return queries.includes(name)
    ? queries.filter((query) => query !== name)
    : [...queries, name];
}

/** Allow or stop adding rows to `table`; allowing starts with no columns. */
export function toggleInsert(
  inserts: InsertChoice[],
  table: WritableTable,
  /** Columns the app's own add writes, ticked from the start. */
  prefill: string[] = []
): InsertChoice[] {
  const has = inserts.some(
    (insert) =>
      insert.databaseId === table.databaseId && insert.tableId === table.tableId
  );
  if (has)
    return inserts.filter(
      (insert) =>
        insert.databaseId !== table.databaseId ||
        insert.tableId !== table.tableId
    );
  return [
    ...inserts,
    {
      databaseId: table.databaseId,
      tableId: table.tableId,
      columns: table.columns
        .map((column) => column.id)
        .filter((id) => prefill.includes(id)),
    },
  ];
}

/** An action as the publish card reads it: the table and columns it writes. */
export type WritingAction = {
  name?: string;
  kind: string;
  databaseId?: string;
  tableId?: string;
  inputs?: { columnId?: string }[];
  fixed?: { columnId?: string; value?: unknown }[];
};

/**
 * The columns of `table` the app's own add fills: those an addRow action
 * on it writes, and those whose id its script names (an addRow call keys
 * cells by column id). A plain text search, so it only pre-ticks boxes.
 */
export function writtenColumns(
  table: WritableTable,
  js: string,
  actions: readonly WritingAction[] = []
): string[] {
  const script = js.toLowerCase();
  const fromActions = new Set(
    actions
      .filter(
        (action) =>
          action.kind === 'addRow' &&
          action.databaseId?.toLowerCase() === table.databaseId.toLowerCase() &&
          action.tableId?.toLowerCase() === table.tableId.toLowerCase()
      )
      .flatMap((action) => [...(action.inputs ?? []), ...(action.fixed ?? [])])
      .map((cell) => cell.columnId?.toLowerCase())
      .filter((id): id is string => !!id)
  );
  return table.columns
    .map((column) => column.id)
    .filter(
      (id) =>
        fromActions.has(id.toLowerCase()) || script.includes(id.toLowerCase())
    );
}

/** A manifest right a published app can't hold, as the owner reads it. */
export type PublishBlocker =
  | 'contacts'
  | 'companies'
  | 'tasks'
  | 'createTasks'
  | 'documents'
  | 'projects'
  | 'createDocuments'
  | 'files';

/**
 * What in the version keeps it from being published at all: people's own
 * records and the rights a published app can't hold. Mirrors
 * `manifest_rights` in `crates/app_publishing/src/domain/policy.rs`.
 */
export function publishBlockers(manifest: {
  contacts?: boolean;
  companies?: boolean;
  tasks?: boolean;
  createTasks?: boolean;
  documents?: boolean;
  projects?: boolean;
  createDocuments?: boolean;
  files?: unknown[];
}): PublishBlocker[] {
  const blockers: PublishBlocker[] = [];
  for (const kind of [
    'contacts',
    'companies',
    'tasks',
    'createTasks',
    'documents',
    'projects',
    'createDocuments',
  ] as const)
    if (manifest[kind]) blockers.push(kind);
  if ((manifest.files ?? []).length > 0) blockers.push('files');
  return blockers;
}

/** Flip one column visitors may fill in `table`'s rows. */
export function toggleInsertColumn(
  inserts: InsertChoice[],
  table: WritableTable,
  columnId: string
): InsertChoice[] {
  return inserts.map((insert) => {
    const same =
      insert.databaseId === table.databaseId &&
      insert.tableId === table.tableId;
    if (!same) return insert;

    const columns = insert.columns.includes(columnId)
      ? insert.columns.filter((column) => column !== columnId)
      : [...insert.columns, columnId];
    return { ...insert, columns };
  });
}

/**
 * The hostname a publish puts the app on: the team's live primary domain,
 * or its oldest live one. Mirrors `primary_host_in` in
 * `crates/customer_domains`; `null` when no domain is live yet, which the
 * server refuses with `no_domain`.
 */
export function publishHost(
  domains: readonly { hostname: string; state: string; primary: boolean }[]
): string | null {
  const live = domains.filter((domain) => domain.state === 'active');
  return (live.find((domain) => domain.primary) ?? live[0])?.hostname ?? null;
}

/** What the Publish card says about where the app goes. */
export type PublishAddress =
  /** The team's domains are still loading: say nothing yet. */
  | { kind: 'loading' }
  /** The live domain it goes live on. */
  | { kind: 'live'; host: string }
  /** The list loaded and the team has no live domain: connect one first. */
  | { kind: 'none' }
  /**
   * The list could not be read, so the team may well have a domain: name
   * it as the team's web address. `checked` is false when the failure was
   * not a plain "you may not read this" (403).
   */
  | { kind: 'team'; checked: boolean };

const FORBIDDEN_CODES: ReadonlySet<string> = new Set([
  'forbidden',
  'FORBIDDEN',
]);

/**
 * Where a first publish goes, as the card says it. "Connect a domain first"
 * only when the list loaded and is empty (or the app has no team, which
 * has no domains); a member who may not read the list (403) hears it goes
 * on the team's web address, and any other failure says the same and that
 * it couldn't be checked.
 */
export function publishAddress(state: {
  hasTeam: boolean;
  status: 'pending' | 'error' | 'success';
  domains:
    | readonly { hostname: string; state: string; primary: boolean }[]
    | undefined;
  /** The failed request's error codes, when it failed. */
  errorCodes?: readonly string[];
}): PublishAddress {
  if (!state.hasTeam) return { kind: 'none' };
  if (state.status === 'pending') return { kind: 'loading' };
  if (state.status === 'error')
    return {
      kind: 'team',
      checked: (state.errorCodes ?? []).some((code) =>
        FORBIDDEN_CODES.has(code)
      ),
    };
  const host = publishHost(state.domains ?? []);
  return host ? { kind: 'live', host } : { kind: 'none' };
}
