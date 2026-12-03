import { expect, it, vi } from 'vitest';
import { getDisplayName } from './displayName';
import type { MacroId } from './macroId';

// Upstream reads names from the account's name cache; stand in for it.
const cache = vi.hoisted(() => ({
  value: { loading: true, updatedAt: 0 } as {
    loading: boolean;
    updatedAt: number;
    name?: { first_name: string; last_name: string };
  },
}));
vi.mock('@queries/auth/user-name-cache-runtime', () => ({
  userNameCache: () => ({ read: () => cache.value }),
}));

const SEAT =
  'macro|support+11111111-1111-4111-8111-111111111111@support.amalgament.com' as MacroId;

it('names a support seat by its role before and after its name loads', () => {
  const read = () => getDisplayName(SEAT, { emailFallback: 'local-part' });
  expect(read()).toBe('Amalgament support');
  cache.value = {
    loading: false,
    updatedAt: 1,
    name: { first_name: 'N/A', last_name: 'N/A' },
  };
  expect(read()).toBe('Amalgament support');
});
