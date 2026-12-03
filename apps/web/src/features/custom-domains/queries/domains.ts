/**
 * The team's connected hostnames, the writes that change them, and the
 * repeated DNS check an open Domains page runs while a hostname waits.
 */
import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import { storageServiceClient } from '@service-storage/client';
import type { DomainError, DomainView } from '@service-storage/custom-domains';
import { queryOptions, useQuery } from '@tanstack/solid-query';
import type { ResultAsync } from 'neverthrow';
import type { Accessor } from 'solid-js';
import { recheckInterval } from '../core/domains';
import { customDomainsKeys } from './keys';

function domainsQueryOptions(teamId: string) {
  return queryOptions({
    queryKey: customDomainsKeys.list(teamId).queryKey,
    queryFn: () =>
      throwOnErr(async () => storageServiceClient.customDomains.list()),
    reconcile: 'hostname',
  });
}

/** The team's hostnames, in the server's order. */
export function useDomainsQuery(
  teamId: Accessor<string>,
  enabled: Accessor<boolean> = () => true
) {
  return useQuery(() => ({
    ...domainsQueryOptions(teamId()),
    enabled: enabled(),
  }));
}

/** Put the server's answer for one hostname into the team's list. */
function settle(teamId: string, domain: DomainView): DomainView {
  queryClient.setQueryData<DomainView[]>(
    customDomainsKeys.list(teamId).queryKey,
    (list) => {
      if (!list) return [domain];
      const found = list.some((entry) => entry.hostname === domain.hostname);
      if (!found) return [...list, domain];
      return list.map((entry) => {
        if (entry.hostname === domain.hostname) return domain;
        // One primary per team: the server moved it to this hostname.
        if (domain.primary) return { ...entry, primary: false };
        return entry;
      });
    }
  );
  return domain;
}

function recheckQueryOptions(teamId: string, hostname: string) {
  return queryOptions({
    queryKey: customDomainsKeys.check(teamId, hostname).queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        storageServiceClient.customDomains
          .check({ hostname })
          .map((domain) => settle(teamId, domain))
      ),
    // The first look happens when the page opens; later ones follow the
    // hostname's state, so a live hostname stops being checked.
    refetchInterval: (query) =>
      recheckInterval(query.state.data?.state ?? 'pending'),
    refetchIntervalInBackground: false,
    retry: false,
    gcTime: 0,
  });
}

/**
 * Look up a waiting hostname's DNS again every 30 seconds while the page
 * that calls this is mounted and the hostname is still pending.
 */
export function useDomainRecheck(
  teamId: Accessor<string>,
  hostname: Accessor<string>
) {
  return useQuery(() => recheckQueryOptions(teamId(), hostname()));
}

function dnsHostQueryOptions(teamId: string, hostname: string) {
  return queryOptions({
    queryKey: customDomainsKeys.dnsHost(teamId, hostname).queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        storageServiceClient.customDomains.dnsHost({ hostname })
      ),
    // Nameservers rarely change; one look per page visit is enough.
    staleTime: 10 * 60 * 1000,
    retry: false,
  });
}

/** Where `hostname`'s DNS is managed, once one is known. */
export function useDnsHostQuery(
  teamId: Accessor<string>,
  hostname: Accessor<string | undefined>
) {
  return useQuery(() => ({
    ...dnsHostQueryOptions(teamId(), hostname() ?? ''),
    enabled: hostname() !== undefined,
  }));
}

export function connectDomain(
  teamId: string,
  hostname: string
): ResultAsync<DomainView, DomainError[]> {
  return storageServiceClient.customDomains
    .connect({ hostname })
    .map((domain) => settle(teamId, domain));
}

export function checkDomain(
  teamId: string,
  hostname: string
): ResultAsync<DomainView, DomainError[]> {
  return storageServiceClient.customDomains
    .check({ hostname })
    .map((domain) => settle(teamId, domain));
}

export function makeDomainPrimary(
  teamId: string,
  hostname: string
): ResultAsync<DomainView, DomainError[]> {
  return storageServiceClient.customDomains
    .makePrimary({ hostname })
    .map((domain) => settle(teamId, domain));
}

export function removeDomain(
  teamId: string,
  hostname: string
): ResultAsync<void, DomainError[]> {
  return storageServiceClient.customDomains.remove({ hostname }).map(() => {
    queryClient.setQueryData<DomainView[]>(
      customDomainsKeys.list(teamId).queryKey,
      (list) => list?.filter((entry) => entry.hostname !== hostname)
    );
  });
}
