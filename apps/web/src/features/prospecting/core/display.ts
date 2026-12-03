import type {
  ProspectFields,
  ProspectingRunAction,
  ProspectListKind,
} from '@queries/prospecting/prospecting';
import { match } from 'ts-pattern';

/** Micro-dollars as dollars, for amounts shown with a currency format. */
export function microsToDollars(micros: number): number {
  return micros / 1_000_000;
}

/** Credits are cents of prepaid balance: 100 credits are one dollar. */
export function creditsToDollars(credits: number): number {
  return credits / 100;
}

/** Dollars as a currency amount in `locale`, e.g. $2.00. */
export function formatUsd(dollars: number, locale: string): string {
  return new Intl.NumberFormat(locale, {
    style: 'currency',
    currency: 'USD',
  }).format(dollars);
}

/** Whether a row is ready to go to the CRM, and if not, what it lacks. */
export type ProspectStatus = 'ready' | 'needs_email' | 'needs_website';

/**
 * The CRM takes people by email and companies by website domain, so a row
 * without one is left out of a send.
 */
export function prospectStatus(
  kind: ProspectListKind,
  fields: ProspectFields
): ProspectStatus {
  return match(kind)
    .with('people', () => (fields.email ? 'ready' : 'needs_email'))
    .with('companies', () => (fields.website ? 'ready' : 'needs_website'))
    .exhaustive();
}

/** The table's six columns. */
export type ProspectColumn =
  | 'name'
  | 'company'
  | 'role'
  | 'location'
  | 'source'
  | 'status';

export const PROSPECT_COLUMNS: readonly ProspectColumn[] = [
  'name',
  'company',
  'role',
  'location',
  'source',
  'status',
];

/**
 * A cell's text. A company list fills Company with the website and Role
 * with the industry, the nearest facts a company has to those columns.
 */
export function prospectCell(
  kind: ProspectListKind,
  column: Exclude<ProspectColumn, 'status'>,
  fields: ProspectFields
): string {
  const people = kind === 'people';
  return match(column)
    .with('name', () => fields.name ?? '')
    .with('company', () =>
      people ? (fields.company ?? '') : (fields.website ?? '')
    )
    .with('role', () =>
      people ? (fields.title ?? '') : (fields.industry ?? '')
    )
    .with('location', () => fields.location ?? '')
    .with('source', () => fields.source ?? '')
    .exhaustive();
}

/** Message key for a run's kind in the history. */
export function runActionKey(action: ProspectingRunAction) {
  return match(action)
    .with('find', () => 'prospecting.runFind' as const)
    .with('refresh', () => 'prospecting.runRefresh' as const)
    .with('emails', () => 'prospecting.runEmails' as const)
    .exhaustive();
}
