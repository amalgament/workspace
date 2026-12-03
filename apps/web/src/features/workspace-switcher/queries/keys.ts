import { createQueryKeys } from '@lukemorales/query-key-factory';

export const workspaceSwitcherKeys = createQueryKeys('workspace-switcher', {
  // Whether the browser is in a support seat is part of the key: a support
  // seat never reads the agency list (see fetchBusinesses).
  businesses: (origin: string, supportSeat: boolean) => [origin, supportSeat],
});
