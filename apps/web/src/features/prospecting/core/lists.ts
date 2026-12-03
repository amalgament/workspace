import type {
  NewProspectList,
  ProspectingSearch,
  ProspectingStopped,
  ProspectList,
} from '@queries/prospecting/prospecting';
import { match } from 'ts-pattern';

/** The three searches a new list can run. */
export type SearchKind = 'companies' | 'local_businesses' | 'people';

/** The new-list form's fields, as typed. */
export type NewListDraft = {
  name: string;
  kind: SearchKind;
  industries: string;
  locations: string;
  keywords: string;
  minEmployees: string;
  maxEmployees: string;
  rows: string;
  search: string;
  country: string;
  titles: string;
  companyWebsites: string;
};

export const EMPTY_DRAFT: NewListDraft = {
  name: '',
  kind: 'companies',
  industries: '',
  locations: '',
  keywords: '',
  minEmployees: '',
  maxEmployees: '',
  rows: '',
  search: '',
  country: '',
  titles: '',
  companyWebsites: '',
};

export type DraftProblem = 'name' | 'search';

/** Message key for why a run stopped early. */
export function stoppedMessageKey(stopped: ProspectingStopped) {
  return match(stopped)
    .with('run_limit', () => 'prospecting.stoppedRunLimit' as const)
    .with('day_limit', () => 'prospecting.stoppedDayLimit' as const)
    .with('out_of_credit', () => 'prospecting.stoppedOutOfCredit' as const)
    .with('spend_limit', () => 'prospecting.stoppedSpendLimit' as const)
    .with('exhausted', () => 'prospecting.stoppedExhausted' as const)
    .with('provider_failed', () => 'prospecting.stoppedProviderFailed' as const)
    .exhaustive();
}

/** Comma- or line-separated values, trimmed, blanks dropped. */
export function splitValues(text: string): string[] {
  return text
    .split(/[,\n]/)
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
}

/**
 * Locations are "US" or "Denver, US", so a comma also separates a city from
 * its country: split on new lines and semicolons only.
 */
export function splitLocations(text: string): string[] {
  return text
    .split(/[;\n]/)
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
}

/** A whole number above zero, or undefined when blank or not a number. */
export function positiveInt(text: string): number | undefined {
  const value = Number(text.trim());
  return text.trim() && Number.isInteger(value) && value > 0
    ? value
    : undefined;
}

const nonEmpty = <T>(values: T[]): T[] | undefined =>
  values.length > 0 ? values : undefined;

/** The request a draft sends, or what it is missing. */
export function draftToRequest(
  draft: NewListDraft
): { ok: true; body: NewProspectList } | { ok: false; problem: DraftProblem } {
  const name = draft.name.trim();
  if (!name) return { ok: false, problem: 'name' };
  return match(draft.kind)
    .with('companies', () => ({
      ok: true as const,
      body: {
        name,
        kind: 'companies' as const,
        industries: nonEmpty(splitValues(draft.industries)),
        locations: nonEmpty(splitLocations(draft.locations)),
        keywords: nonEmpty(splitValues(draft.keywords)),
        minEmployees: positiveInt(draft.minEmployees),
        maxEmployees: positiveInt(draft.maxEmployees),
        rows: positiveInt(draft.rows),
      },
    }))
    .with('local_businesses', () => {
      const search = draft.search.trim();
      if (!search) return { ok: false as const, problem: 'search' as const };
      return {
        ok: true as const,
        body: {
          name,
          kind: 'local_businesses' as const,
          search,
          country: draft.country.trim() || undefined,
        },
      };
    })
    .with('people', () => ({
      ok: true as const,
      body: {
        name,
        kind: 'people' as const,
        titles: nonEmpty(splitValues(draft.titles)),
        companyDomains: nonEmpty(splitValues(draft.companyWebsites)),
        locations: nonEmpty(splitLocations(draft.locations)),
        rows: positiveInt(draft.rows),
      },
    }))
    .exhaustive();
}

/** Newest first by creation time. */
export function newestFirst(lists: readonly ProspectList[]): ProspectList[] {
  return [...lists].sort(
    (a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt)
  );
}

/**
 * The search a draft describes, for pricing before it runs, or undefined
 * while it names nothing to look for. The list's name plays no part.
 */
export function draftToSearch(
  draft: NewListDraft
): ProspectingSearch | undefined {
  const request = draftToRequest({ ...draft, name: 'estimate' });
  if (!request.ok) return undefined;
  const { name: _name, ...search } = request.body;
  const named = match(search)
    .with(
      { kind: 'companies' },
      (companies) =>
        (companies.industries?.length ?? 0) +
          (companies.keywords?.length ?? 0) +
          (companies.locations?.length ?? 0) >
        0
    )
    .with({ kind: 'local_businesses' }, () => true)
    .with(
      { kind: 'people' },
      (people) =>
        (people.titles?.length ?? 0) + (people.companyDomains?.length ?? 0) > 0
    )
    .exhaustive();
  return named ? search : undefined;
}
