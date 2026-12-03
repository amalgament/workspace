import { throwOnErr } from '@core/util/result';
import { refreshSharedAccess } from '@queries/access-requests/requests';
import { accessRequestsClient } from '@service-storage/access-requests';
import { storageServiceClient } from '@service-storage/client';
import { ShareEntityType } from '@service-storage/generated/schemas/shareEntityType';
import type {
  AccessRequest,
  DataShareRequest,
} from '../context/notifications-inbox-context';

const shareEntityType = (type: string) =>
  Object.values(ShareEntityType).find((candidate) => candidate === type);

/**
 * Approve an access request at the level asked for, or deny it. Resolving
 * supersedes the request's notification for every reviewer.
 */
export async function resolveAccessRequest(
  request: AccessRequest,
  approve: boolean
): Promise<void> {
  const entityType = shareEntityType(request.entityType);
  if (!entityType) throw new Error('Access requests are not supported here');
  const entity = { entityType, entityId: request.entityId };
  await throwOnErr(() =>
    accessRequestsClient.resolve(
      entity,
      request.requestId,
      request.revision,
      approve ? request.level : null
    )
  );
  refreshSharedAccess(entity);
}

/**
 * Share a database the viewer owns with a team app's team, through the
 * app: the server checks again that the app is still shared, still needs
 * the database at that level, and that the viewer owns it and is on the
 * team, and never lowers what the team already has.
 */
export async function shareDatabaseWithTeam(
  request: DataShareRequest
): Promise<void> {
  const level = request.level;
  if (level === 'comment') throw new Error('Apps never ask for comment');
  await throwOnErr(async () =>
    storageServiceClient.apps.approveDataShare({
      id: request.appId,
      databaseId: request.databaseId,
      level,
    })
  );
  refreshSharedAccess({ entityType: 'database', entityId: request.databaseId });
}
