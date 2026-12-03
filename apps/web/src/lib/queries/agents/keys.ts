import { createQueryKeys } from '@lukemorales/query-key-factory';

export const agentKeys = createQueryKeys('agents', {
  list: null,
  codingPreferences: null,
  codingAgents: null,
  autoArchivePreferences: null,
  askFirst: null,
  heldAction: (id: string) => [id],
  apiKey: (agentId: string) => [agentId],
});
