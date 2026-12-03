import { errAsync, okAsync } from 'neverthrow';
import { expect, it, vi } from 'vitest';

const getApp = vi.hoisted(() => vi.fn());
const listDashboards = vi.hoisted(() => vi.fn());
vi.mock('@service-storage/client', () => ({
  storageServiceClient: {
    apps: { get: getApp },
    dashboards: { list: listDashboards },
  },
}));
vi.mock('@core/constant/allBlocks', () => ({ itemToSafeName: () => '' }));
vi.mock('@service-cognition/client', () => ({ cognitionApiServiceClient: {} }));
vi.mock('@service-email/client', () => ({ emailClient: {} }));
vi.mock('@service-storage/messages', () => ({ entityMessagesClient: {} }));
vi.mock('../../email/thread', () => ({ threadQueryOptions: vi.fn() }));
vi.mock('../../client', () => ({ queryClient: {} }));
vi.mock('../../agent-session/mention-fetchers', () => ({
  fetchAgentSessionMentionPreviews: vi.fn(),
}));

import { fetchRestPreviewBatch } from '../fetchers';

it('previews an app its viewer can open, a deleted one as gone, a hidden one as no access', async () => {
  getApp.mockReturnValueOnce(
    okAsync({
      id: 'intake',
      name: 'Client intake',
      ownerId: 'macro|wolf@macro.com',
      access: 'owner',
      updatedAt: '2026-11-16T00:00:00Z',
    })
  );
  const owned = await fetchRestPreviewBatch([{ type: 'app', id: 'intake' }]);
  expect(getApp).toHaveBeenCalledWith({ id: 'intake' });
  expect(owned.previews.get('intake')).toEqual({
    id: 'intake',
    type: 'app',
    access: 'access',
    loading: false,
    rawName: 'Client intake',
    name: 'Client intake',
    owner: 'macro|wolf@macro.com',
    updatedAt: '2026-11-16T00:00:00Z',
  });

  getApp.mockReturnValueOnce(
    errAsync([{ code: 'NOT_FOUND', message: 'No such app', refusal: null }])
  );
  const gone = await fetchRestPreviewBatch([{ type: 'app', id: 'deleted' }]);
  expect(gone.previews.get('deleted')).toEqual({
    id: 'deleted',
    type: 'app',
    access: 'does_not_exist',
    loading: false,
  });

  getApp.mockReturnValueOnce(
    errAsync([
      { code: 'FORBIDDEN', message: 'Another team', refusal: 'other_team' },
    ])
  );
  const denied = await fetchRestPreviewBatch([{ type: 'app', id: 'theirs' }]);
  expect(denied.previews.get('theirs')).toEqual({
    id: 'theirs',
    type: 'app',
    access: 'no_access',
    loading: false,
  });
});

it('previews dashboards from one read of the catalog', async () => {
  listDashboards.mockReturnValueOnce(
    okAsync([
      {
        id: 'pipeline',
        name: 'Pipeline',
        access: 'view',
        updatedAt: '2026-11-15T00:00:00Z',
      },
    ])
  );
  const previews = await fetchRestPreviewBatch([
    { type: 'dashboard', id: 'pipeline' },
    { type: 'dashboard', id: 'unlisted' },
  ]);
  expect(listDashboards).toHaveBeenCalledTimes(1);
  expect(previews.previews.get('pipeline')).toEqual({
    id: 'pipeline',
    type: 'dashboard',
    access: 'access',
    loading: false,
    rawName: 'Pipeline',
    name: 'Pipeline',
    updatedAt: '2026-11-15T00:00:00Z',
  });
  expect(previews.previews.get('unlisted')).toEqual({
    id: 'unlisted',
    type: 'dashboard',
    access: 'no_access',
    loading: false,
  });
});
