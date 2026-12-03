import { createQueryKeys } from '@lukemorales/query-key-factory';

/** Keyed by team, since the routes answer for the viewer's team. */
export const customDomainsKeys = createQueryKeys('custom-domains', {
  list: (teamId: string) => ({ queryKey: [teamId] }),
  check: (teamId: string, hostname: string) => ({
    queryKey: [teamId, hostname],
  }),
  dnsHost: (teamId: string, hostname: string) => ({
    queryKey: [teamId, hostname],
  }),
});
