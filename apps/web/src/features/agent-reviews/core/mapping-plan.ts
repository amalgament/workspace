import type { MappedImportReport } from '@service-cognition/import';
import { match } from 'ts-pattern';

type MappedTarget =
  MappedImportReport['mapping']['resources'][number]['target'];

/** What a resource's records become, as the person reads it. */
export function targetLabel(target: MappedTarget): string {
  return match(target)
    .with('company', () => 'CRM companies')
    .with('contact', () => 'CRM contacts')
    .with('deal', () => 'Deals in a new pipeline')
    .with('task', () => 'Tasks')
    .with('project', () => 'Projects')
    .with('document', () => 'Documents')
    .with('calendar_event', () => 'An events table')
    .with('file', () => 'A files table (names and links)')
    .with('table', () => 'A database table')
    .exhaustive();
}

/** How many records, as an estimate the person can trust. */
export function recordsLabel(records: number, atLeast: boolean): string {
  const noun = records === 1 ? 'record' : 'records';
  return atLeast
    ? `At least ${records.toLocaleString()} ${noun}`
    : `About ${records.toLocaleString()} ${noun}`;
}

/** One line on what a resource's copy did so far. */
export function progressLabel(
  progress: MappedImportReport['progress'][number]
): string {
  const parts = [`${progress.copied.toLocaleString()} copied`];
  if (progress.skipped > 0)
    parts.push(`${progress.skipped.toLocaleString()} already here`);
  if (progress.failed > 0)
    parts.push(`${progress.failed.toLocaleString()} could not be copied`);
  if ((progress.unconfirmed ?? 0) > 0)
    parts.push(
      `${(progress.unconfirmed ?? 0).toLocaleString()} to check (a stopped copy was writing them)`
    );
  if (progress.capped) parts.push('stopped at the 200,000 record limit');
  return parts.join(', ');
}
