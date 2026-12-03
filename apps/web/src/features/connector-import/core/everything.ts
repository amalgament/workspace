import type {
  CrmImportSource,
  EverythingReport,
  WorkspaceImportSource,
} from '@service-cognition/import';
import { match } from 'ts-pattern';

/** Where a one-click import is, as the person reads it. */
export type EverythingPhase =
  /** Started; the first report has not arrived. */
  | 'starting'
  /** Reading the workspace to find everything in it. */
  | 'reading'
  /** Copying what it found. */
  | 'importing'
  | 'done'
  | 'failed'
  | 'stopped';

export type EverythingCount = { label: string; value: number };

export type EverythingProgress = {
  phase: EverythingPhase;
  /** What the workspace holds, per kind of object. */
  counts: EverythingCount[];
  imported: number;
  /** Objects this import copies, done or not. */
  total: number;
  failures: { id: string; title: string; reason: string }[];
  error: string | null;
  /** Notion pages land in this folder. */
  rootFolderId: string | null;
};

const CRM_SOURCES: readonly string[] = [
  'hubspot',
  'pipedrive',
  'attio',
  'salesforce',
  'close',
  'gohighlevel',
] satisfies CrmImportSource[];

/** Whether a source is a CRM, imported into the CRM. */
export function isCrmSource(
  source: string | undefined
): source is CrmImportSource {
  return source !== undefined && CRM_SOURCES.includes(source);
}

const WORKSPACE_SOURCES: ReadonlySet<string> = new Set<WorkspaceImportSource>([
  'notion',
  'linear',
  'jira',
  // Task tools.
  'asana',
  'trello',
  'clickup',
  'github',
  'todoist',
  'monday',
]);

/** Whether a source can be imported whole in one click. */
export function isWorkspaceSource(
  source: string | undefined
): source is WorkspaceImportSource {
  return (
    source !== undefined &&
    (WORKSPACE_SOURCES.has(source) || isCrmSource(source))
  );
}

function countsOf(
  report: EverythingReport | undefined,
  source: WorkspaceImportSource,
  scanned: EverythingReport['scanned']
): EverythingCount[] {
  if (source === 'notion')
    return [
      { label: 'Pages', value: scanned?.pages ?? report?.pages ?? 0 },
      {
        label: 'Databases',
        value: scanned?.dataSources ?? report?.dataSources ?? 0,
      },
      { label: 'Rows', value: report?.databaseRows ?? 0 },
    ];
  if (isCrmSource(source))
    return scanned
      ? [
          { label: 'Records', value: scanned.pages },
          { label: 'Pipelines', value: scanned.dataSources },
        ]
      : [
          { label: 'Companies', value: report?.companies ?? 0 },
          { label: 'Contacts', value: report?.contacts ?? 0 },
          { label: 'Deals', value: report?.deals ?? 0 },
        ];
  return [
    {
      label: 'Projects',
      value: scanned?.dataSources ?? report?.projects ?? 0,
    },
    { label: 'Issues', value: scanned?.pages ?? report?.issues ?? 0 },
  ];
}

function phaseOf(report: EverythingReport | undefined): EverythingPhase {
  if (!report?.oneClick) return 'starting';
  return match(report.status ?? null)
    .with('running', () => 'reading' as const)
    .with('ready', 'importing', () => 'importing' as const)
    .with('completed', () => 'done' as const)
    .with('failed', () => 'failed' as const)
    .with('dismissed', () => 'stopped' as const)
    .with(null, () => 'starting' as const)
    .exhaustive();
}

/**
 * The progress view of a one-click import: counts per kind (what has been
 * found while reading, what the workspace holds once read), how many
 * objects are in, and what failed.
 */
export function everythingProgress(
  report: EverythingReport | undefined,
  source: WorkspaceImportSource
): EverythingProgress {
  const phase = phaseOf(report);
  const scanned = phase === 'reading' ? report?.scanned : undefined;
  const counts = countsOf(report, source, scanned);
  const failures = (report?.failures ?? []).map((item) => ({
    id: item.importId,
    title: item.title,
    reason: item.reason ?? '',
  }));
  const imported = report?.imported ?? 0;
  return {
    phase,
    counts: [...counts, { label: 'Failed', value: failures.length }],
    imported,
    total: imported + (report?.waiting ?? 0) + (report?.writing ?? 0),
    failures,
    error: report?.error ?? null,
    rootFolderId: report?.rootFolderId ?? null,
  };
}
