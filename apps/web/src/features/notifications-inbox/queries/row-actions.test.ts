import { okAsync } from 'neverthrow';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { shareDatabaseWithTeam } from './row-actions';

const clients = vi.hoisted(() => ({
  approveDataShare: vi.fn(),
  refreshSharedAccess: vi.fn(),
}));

vi.mock('@service-storage/client', () => ({
  storageServiceClient: { apps: { approveDataShare: clients.approveDataShare } },
}));
vi.mock('@queries/access-requests/requests', () => ({
  refreshSharedAccess: clients.refreshSharedAccess,
}));
vi.mock('@service-storage/access-requests', () => ({
  accessRequestsClient: {},
}));

const request = {
  kind: 'data_share' as const,
  requestId: 'request-1',
  appId: 'app-1',
  databaseId: 'db-1',
  level: 'edit' as const,
};

beforeEach(() => {
  vi.clearAllMocks();
  clients.approveDataShare.mockReturnValue(okAsync({}));
});

describe('sharing a database with the team for an app', () => {
  it('asks the app to share it, so the server checks it is still needed', async () => {
    await shareDatabaseWithTeam(request);

    expect(clients.approveDataShare).toHaveBeenCalledWith({
      id: 'app-1',
      databaseId: 'db-1',
      level: 'edit',
    });
    expect(clients.refreshSharedAccess).toHaveBeenCalledWith({
      entityType: 'database',
      entityId: 'db-1',
    });
  });
});
