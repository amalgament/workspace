import { createQueryKeys } from '@lukemorales/query-key-factory';

export const connectionShareKeys = createQueryKeys('connectionShares', {
  shares: (appSlug: string) => [appSlug],
  uses: (appSlug: string) => [appSlug],
  sharedWithMe: null,
  serverShares: (url: string) => [url],
  serverUses: (url: string) => [url],
  serversSharedWithMe: null,
});
