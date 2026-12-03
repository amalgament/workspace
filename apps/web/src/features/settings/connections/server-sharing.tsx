import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import {
  useRevokeServerShareMutation,
  useServerSharesQuery,
  useServerShareUsesQuery,
  useShareServerMutation,
} from '@queries/connection-shares/server-shares';
import { SharingControls } from './connection-sharing';

/**
 * The owner's view of who may use their custom MCP server at `url`: the
 * same controls as a connected app's, with what view only means for a
 * server that is not ours, and when a shared server runs.
 */
export function ServerSharing(props: { url: string }) {
  const shares = useServerSharesQuery(() => props.url);
  const uses = useServerShareUsesQuery(() => props.url);
  const share = useShareServerMutation();
  const revoke = useRevokeServerShareMutation();
  const failed = () => toast.failure(t('connectionSharing.updateFailed'));

  return (
    <SharingControls
      shares={shares.isPending ? [] : (shares.data ?? [])}
      uses={uses.isPending ? [] : (uses.data ?? [])}
      loading={shares.isPending}
      loadFailed={shares.isError}
      busy={share.isPending || revoke.isPending}
      shareHint={t('connectionSharing.serverShareHint')}
      noTeam={t('connectionSharing.serverNoTeam')}
      note={`${t('connectionSharing.serverViewOnlyNote')} ${t('connectionSharing.serverPresentNote')}`}
      onGrant={(grantee, mode) =>
        share.mutate({ url: props.url, grantee, mode }, { onError: failed })
      }
      onRevoke={(existing) =>
        revoke.mutate({ id: existing.id, url: props.url }, { onError: failed })
      }
    />
  );
}
