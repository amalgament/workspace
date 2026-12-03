/**
 * What one app version may reach. The server checks a manifest when the
 * version is saved; the bridge refuses every call outside it, and a viewer
 * who did not write the version allows it on a consent card first.
 */
import { match } from 'ts-pattern';
import type { BridgeCall } from './protocol';

export type DeclaredDatabase = {
  databaseId: string;
  tableIds: string[];
  name?: string;
};

/** A workspace image the app shows with `showFile`. */
export type DeclaredFile = {
  fileId: string;
  name?: string;
};

export type AppManifest = {
  reads?: DeclaredDatabase[];
  writes?: DeclaredDatabase[];
  contacts?: boolean;
  companies?: boolean;
  tasks?: boolean;
  createTasks?: boolean;
  documents?: boolean;
  projects?: boolean;
  /** Workspace images it shows (`showFile`). */
  files?: DeclaredFile[];
  /** Sites it shows images from; the only network it gets. */
  imageHosts?: string[];
  /** Whether it hands the person files to save (`download`). */
  downloads?: boolean;
  /** Whether it prints what it shows (`print`). */
  print?: boolean;
  /** Whether it creates documents as the viewer (`createDocument`). */
  createDocuments?: boolean;
  /** Whether it copies text to the clipboard (`copyText`). */
  clipboard?: boolean;
  /** Its named actions; each writes a table `writes` declares. */
  actions?: DeclaredAction[];
};

/** One thing the app's buttons do, run by name (`workspace.runAction`). */
export type DeclaredAction = {
  name: string;
  label?: string;
  description?: string;
  kind: 'addRow' | 'updateRow' | 'createTask';
  databaseId?: string;
  tableId?: string;
  inputs?: { name: string; columnId?: string; field?: string }[];
  fixed?: { columnId?: string; field?: string; value?: unknown }[];
};

/** A manifest that allows nothing but notices. */
export const NOTHING: AppManifest = {};

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

function declared(list: DeclaredDatabase[] | undefined, databaseId: string) {
  return (list ?? []).find((entry) => same(entry.databaseId, databaseId));
}

/** The tables of `databaseId` the manifest lets the app read. */
export function readTables(
  manifest: AppManifest,
  databaseId: string
): string[] {
  return declared(manifest.reads, databaseId)?.tableIds ?? [];
}

function writes(manifest: AppManifest, databaseId: string, tableId: string) {
  return (declared(manifest.writes, databaseId)?.tableIds ?? []).some((table) =>
    same(table, tableId)
  );
}

/**
 * Why the manifest refuses `call`, as a message safe to show the app, or
 * `null` when it is declared. Named queries were checked against the
 * manifest when they were saved, and the server checks each run again.
 */
export function undeclared(
  manifest: AppManifest,
  call: BridgeCall
): string | null {
  const unless = (allowed: boolean | undefined, what: string) =>
    allowed ? null : `This app did not declare that it ${what}.`;
  return (
    match(call)
      // The viewer's own identity needs no declaring.
      .with(
        { method: 'runQuery' },
        { method: 'toast' },
        { method: 'me' },
        () => null
      )
      .with({ method: 'readRows' }, ({ databaseId }) =>
        unless(
          readTables(manifest, databaseId).length > 0,
          'reads this database'
        )
      )
      .with(
        { method: 'addRow' },
        { method: 'updateRow' },
        ({ databaseId, tableId }) =>
          unless(writes(manifest, databaseId, tableId), 'changes this table')
      )
      .with({ method: 'listTasks' }, () =>
        unless(manifest.tasks, 'reads tasks')
      )
      .with({ method: 'createTask' }, () =>
        unless(manifest.createTasks, 'creates tasks')
      )
      .with({ method: 'listContacts' }, () =>
        unless(manifest.contacts, 'reads contacts')
      )
      .with({ method: 'listCompanies' }, () =>
        unless(manifest.companies, 'reads companies')
      )
      .with({ method: 'runAction' }, ({ name }) => {
        const action = (manifest.actions ?? []).find(
          (declared) => declared.name === name
        );
        // The server checks the action again, against the current version.
        if (!action) return `This app did not declare an action named ${name}.`;
        if (action.kind === 'createTask')
          return unless(manifest.createTasks, 'creates tasks');
        return action.databaseId &&
          action.tableId &&
          writes(manifest, action.databaseId, action.tableId)
          ? null
          : `This app did not declare an action named ${name}.`;
      })
      .with({ method: 'showFile' }, ({ fileId }) =>
        unless(
          (manifest.files ?? []).some((file) => same(file.fileId, fileId)),
          'shows this file'
        )
      )
      .with({ method: 'download' }, () =>
        unless(manifest.downloads, 'saves files')
      )
      .with({ method: 'print' }, () => unless(manifest.print, 'prints'))
      .with({ method: 'createDocument' }, () =>
        unless(manifest.createDocuments, 'creates documents')
      )
      .with({ method: 'copyText' }, () =>
        unless(manifest.clipboard, 'copies text')
      )
      .exhaustive()
  );
}

/** One line of a consent card, before translation. */
export type ManifestLine =
  | { kind: 'database'; name: string }
  | { kind: 'contacts' | 'companies' | 'tasks' | 'documents' | 'projects' }
  | { kind: 'createTasks' | 'createDocuments' }
  /** How many workspace images; the server never keeps an app's name for one. */
  | { kind: 'files'; count: number }
  /** `reachesData`: the app also reads workspace data, which an image
   * address can carry to these sites. */
  | { kind: 'imageHosts'; hosts: string[]; reachesData: boolean }
  | { kind: 'downloads' | 'print' | 'clipboard' };

/** Whether the manifest lets the app read any workspace data. */
export function readsData(manifest: AppManifest): boolean {
  return (
    (manifest.reads ?? []).length > 0 ||
    (manifest.writes ?? []).length > 0 ||
    (manifest.files ?? []).length > 0 ||
    !!manifest.contacts ||
    !!manifest.companies ||
    !!manifest.tasks ||
    !!manifest.documents ||
    !!manifest.projects
  );
}

const databases = (list: DeclaredDatabase[] | undefined): ManifestLine[] =>
  (list ?? []).map((entry) => ({ kind: 'database', name: entry.name ?? '' }));

/**
 * The consent card's lines: what the app reads or shows, what it changes,
 * and what it does for the person when they click.
 */
export function manifestSummary(manifest: AppManifest): {
  reads: ManifestLine[];
  writes: ManifestLine[];
  gives: ManifestLine[];
} {
  const reads = databases(manifest.reads);
  for (const kind of [
    'contacts',
    'companies',
    'tasks',
    'documents',
    'projects',
  ] as const)
    if (manifest[kind]) reads.push({ kind });
  if ((manifest.files ?? []).length > 0)
    reads.push({ kind: 'files', count: (manifest.files ?? []).length });
  if ((manifest.imageHosts ?? []).length > 0)
    reads.push({
      kind: 'imageHosts',
      hosts: [...(manifest.imageHosts ?? [])],
      reachesData: readsData(manifest),
    });
  const writes = databases(manifest.writes);
  if (manifest.createTasks) writes.push({ kind: 'createTasks' });
  if (manifest.createDocuments) writes.push({ kind: 'createDocuments' });
  const gives: ManifestLine[] = [];
  for (const kind of ['downloads', 'print', 'clipboard'] as const)
    if (manifest[kind]) gives.push({ kind });
  return { reads, writes, gives };
}
