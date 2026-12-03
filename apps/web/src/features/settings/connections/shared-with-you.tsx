import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import { PipedreamConnectorIcon } from '@core/pipedream/ConnectorIcon';
import { getDisplayName, tryMacroId } from '@core/user';
import PlugIcon from '@icon/system/regular/plug.svg';
import {
  useHideSharedServerMutation,
  useServersSharedWithMeQuery,
} from '@queries/connection-shares/server-shares';
import { useSharedWithMeQuery } from '@queries/connection-shares/shares';
import type { ShareMode } from '@service-cognition/client';
import { For } from 'solid-js';
import { match } from 'ts-pattern';
import { ConnectAction } from '../integration-ui';
import { IntegrationListRow } from './integrations-list';

function ownerName(userId: string) {
  return getDisplayName(tryMacroId(userId)) || userId;
}

function modeLabel(mode: ShareMode) {
  return match(mode)
    .with('read_only', () => t('connectionSharing.canView'))
    .with('read_write', () => t('connectionSharing.canMakeChanges'))
    .with('routine_drafts', () => t('connectionSharing.routineDraftsLabel'))
    .exhaustive();
}

/**
 * Connections teammates shared with the viewer: their AI uses them on the
 * owner's account. Only the owner changes or removes a share, so these rows
 * have no actions (no Disconnect).
 */
export function SharedWithYouRows() {
  const shared = useSharedWithMeQuery();
  const rows = () => (shared.isPending ? [] : (shared.data ?? []));
  return (
    <>
      <For each={rows()}>
        {(row) => (
          <IntegrationListRow
            icon={
              <PipedreamConnectorIcon appSlug={row.app_slug} class="size-5" />
            }
            name={row.server_name}
            kind="mcp"
            description={t('connectionSharing.sharedHint', {
              name: ownerName(row.owner_id),
            })}
            categories={[t('connectionSharing.sharedWithYou')]}
            status="connected"
            statusLabel={t('connectionSharing.sharedBy', {
              name: ownerName(row.owner_id),
            })}
          >
            <span class="text-sm text-ink-muted">{modeLabel(row.mode)}</span>
          </IntegrationListRow>
        )}
      </For>
      <SharedServersWithYouRows />
    </>
  );
}

/**
 * Custom MCP servers teammates shared with the viewer: who shared each and
 * what it allows. The viewer can hide one from their own tools and show it
 * again; only the owner changes or removes the share.
 */
export function SharedServersWithYouRows() {
  const shared = useServersSharedWithMeQuery();
  const hide = useHideSharedServerMutation();
  const rows = () => (shared.isPending ? [] : (shared.data ?? []));
  return (
    <For each={rows()}>
      {(row) => (
        <IntegrationListRow
          icon={<PlugIcon />}
          name={row.server_name}
          kind="mcp"
          description={t('connectionSharing.serverSharedHint', {
            name: ownerName(row.owner_id),
          })}
          categories={[t('connectionSharing.sharedWithYou')]}
          status={row.hidden ? 'disconnected' : 'connected'}
          statusLabel={t('connectionSharing.sharedBy', {
            name: ownerName(row.owner_id),
          })}
          muted={row.hidden}
        >
          <span class="text-sm text-ink-muted">
            {modeLabel(row.mode)}
            {row.hidden ? ` · ${t('connectionSharing.hidden')}` : ''}
          </span>
          <ConnectAction
            label={
              row.hidden
                ? t('connectionSharing.show')
                : t('connectionSharing.hide')
            }
            ariaLabel={
              row.hidden
                ? t('connectionSharing.showFor', { name: row.server_name })
                : t('connectionSharing.hideFor', { name: row.server_name })
            }
            variant="neutral"
            disabled={hide.isPending}
            onClick={() =>
              hide.mutate(
                { key: row.key, hidden: !row.hidden },
                {
                  onError: () =>
                    toast.failure(t('connectionSharing.hideFailed')),
                }
              )
            }
          />
        </IntegrationListRow>
      )}
    </For>
  );
}
