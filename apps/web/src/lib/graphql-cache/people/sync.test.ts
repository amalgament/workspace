import { beforeEach, expect, it, vi } from 'vitest';

const load = vi.hoisted(() => vi.fn());
vi.mock('../worker/wasm-module', () => ({ loadCacheWasm: load }));

import { isCacheRequest } from '../worker/coordinator-protocol';
import { CacheWorkerCore } from '../worker/worker-core';
import { isContactReconcile, parseContactSnapshot } from './sync-protocol';

const scope = {
  identity: 'macro|viewer@example.com',
  storageGeneration: '00000000-0000-4000-8000-000000000001',
};
const fence = '00000000-0000-4000-8000-000000000002';
const snapshot = { fence, ids: [], nextCursor: null, incomplete: false };
const reconcile = {
  scope,
  fence,
  viewer: scope.identity,
  requested: ['macro|person@example.com'],
  present: [],
};
beforeEach(() => {
  load.mockReset();
});

it('validates explicit continuation and bounded requested evidence', () => {
  expect(parseContactSnapshot(snapshot)).toEqual(snapshot);
  expect(() =>
    parseContactSnapshot({ fence, ids: [], incomplete: false })
  ).toThrow();
  expect(isContactReconcile(reconcile)).toBe(true);
  expect(
    isContactReconcile({
      ...reconcile,
      requested: Array(501).fill('macro|person@example.com'),
    })
  ).toBe(false);
  expect(
    isCacheRequest({
      id: 1,
      kind: 'contact-snapshot',
      request: { scope, scan: { after: null, limit: 500 } },
    })
  ).toBe(true);
  expect(
    isCacheRequest({
      id: 1,
      kind: 'contact-snapshot',
      request: { scope, scan: { after: null, limit: 501 } },
    })
  ).toBe(false);
  expect(
    isCacheRequest({
      id: 1,
      kind: 'hydrate',
      query: '{user{id}}',
      data: {},
      hydrationScope: { ...scope, contactFence: fence },
    })
  ).toBe(true);
});
it('worker reconciliation fans out removed-record invalidation, not just a hydration hint', async () => {
  const contactReconcile = vi.fn().mockResolvedValue({
    revision: '1',
    revisionAdvanced: true,
    affectedOps: ['op'],
    changed: ['GraphqlContact:one'],
    searchChangedBuckets: ['person'],
    reset: false,
  });
  load.mockResolvedValue({
    openCache: async () => ({
      contactSnapshot: async () => snapshot,
      contactReconcile,
    }),
  });
  const port = { postMessage: vi.fn() };
  const core = new CacheWorkerCore();
  core.addPort(port);
  await core.handleRequest(port, {
    id: 1,
    kind: 'init',
    scope: 'contact-sync',
  });
  port.postMessage.mockClear();
  await core.handleRequest(port, {
    id: 2,
    kind: 'contact-reconcile',
    request: reconcile,
  });
  expect(contactReconcile).toHaveBeenCalledWith(reconcile);
  expect(port.postMessage).toHaveBeenCalledWith(
    expect.objectContaining({
      kind: 'ops-affected',
      keys: ['GraphqlContact:one'],
    })
  );
  expect(port.postMessage).toHaveBeenCalledWith({
    kind: 'cache-changed',
    revision: '1',
    searchChangedBuckets: ['person'],
  });
});
