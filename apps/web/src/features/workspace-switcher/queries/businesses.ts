import { queryOptions } from '@tanstack/solid-query';
import { ResultAsync } from 'neverthrow';
import {
  type Business,
  type Listed,
  mergeBusinesses,
} from '../core/businesses';
import { workspaceSwitcherKeys } from './keys';

type Fetch = typeof fetch;

function isListed(value: unknown): value is Listed {
  const v = value as Partial<Listed> | null;
  return !!v && typeof v.id === 'string' && typeof v.name === 'string';
}

/** The `items` of a list answer, or `undefined` when there is no usable one. */
async function listAt(
  url: string,
  fetchImpl: Fetch
): Promise<Listed[] | undefined> {
  const sent = await ResultAsync.fromPromise(
    fetchImpl(url, {
      method: 'GET',
      credentials: 'include',
      headers: { accept: 'application/json' },
    }),
    () => undefined
  );
  if (sent.isErr() || !sent.value.ok) return undefined;
  const body = await ResultAsync.fromPromise(
    sent.value.json(),
    () => undefined
  );
  if (body.isErr()) return undefined;
  const items = (body.value as { items?: unknown } | undefined)?.items;
  return Array.isArray(items) ? items.filter(isListed) : undefined;
}

/**
 * Everything this person can enter. A failed own-organizations read means no
 * switcher (empty); the staff list answers 404 for everyone who is not staff,
 * and the agency list is empty for anyone with no client business, which
 * simply adds nothing. A support seat never reads the agency list: it is in
 * a business as Amalgament support, and the staff person's own client
 * businesses are no business of the one it is helping.
 */
export async function fetchBusinesses(
  origin: string,
  fetchImpl: Fetch = fetch,
  supportSeat = false
): Promise<Business[]> {
  const [own, supported, clients] = await Promise.all([
    listAt(`${origin}/api/v1/orgs`, fetchImpl),
    listAt(`${origin}/api/v1/staff/orgs`, fetchImpl),
    supportSeat
      ? Promise.resolve(undefined)
      : listAt(`${origin}/api/v1/agency/orgs`, fetchImpl),
  ]);
  if (!own) return [];
  return mergeBusinesses(own, supported ?? [], clients ?? []);
}

const BUSINESSES_STALE_MS = 60_000;

/**
 * Module-scope factory (FE-69): the origin, and whether the signed-in
 * account is a support seat, undefined until that is known. Nothing is
 * read until it is, so a support seat never asks for the agency list.
 */
export function businessesQueryOptions(
  origin: string | undefined,
  supportSeat: boolean | undefined
) {
  return queryOptions({
    queryKey: workspaceSwitcherKeys.businesses(
      origin ?? '',
      supportSeat ?? false
    ).queryKey,
    queryFn: () => fetchBusinesses(origin ?? '', fetch, supportSeat ?? false),
    enabled: !!origin && supportSeat !== undefined,
    staleTime: BUSINESSES_STALE_MS,
    throwOnError: false,
  });
}
