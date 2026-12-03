import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import { brand } from '@core/constant/brand';
import { ConnectedAppIcon } from '@core/pipedream/ConnectedAppIcon';
import { createPipedreamCatalogConnect } from '@core/pipedream/catalog';
import { fireAndForget } from '@core/util/fireAndForget';
import PlugIcon from '@icon/system/regular/plug.svg';
import {
  useDeletePipedreamConnectionMutation,
  useUpdatePipedreamConnectionMutation,
} from '@queries/pipedream-connectors';
import { Button, Dialog, Panel } from '@ui';
import {
  createEffect,
  createSignal,
  type JSX,
  on,
  Show,
  Suspense,
} from 'solid-js';
import { match } from 'ts-pattern';
import { ConnectAction } from '../integration-ui';
import {
  readMcpAuthAttempted,
  writeMcpAuthAttempted,
} from '../mcp-auth-attempt';
import {
  type ConnectionMenuItem,
  ConnectionRowActions,
} from './connection-more';
import { ConnectionSharing } from './connection-sharing';
import {
  type DisconnectConfirm,
  DisconnectConfirmDialog,
} from './disconnect-confirm';
import {
  IntegrationListRow,
  type IntegrationStatus,
} from './integrations-list';
import type { Leftover } from './model';
import { useNativeMcpActions } from './native-actions';
import { ServerSharing } from './server-sharing';

/** Overlaid catalog apps read as agent tools; other native servers are custom. */
export function leftoverCategories(
  leftover: Leftover,
  overlaidAppSlug: string | undefined
): string[] {
  return leftover.kind === 'native-mcp' && !overlaidAppSlug
    ? ['Custom MCP']
    : ['Agent tools'];
}

function leftoverDisabled(leftover: Leftover): boolean {
  return match(leftover)
    .with({ kind: 'native-mcp' }, (row) => row.authenticated && !row.enabled)
    .with({ kind: 'pipedream' }, (row) => !row.enabled)
    .exhaustive();
}

export function LeftoverRow(props: {
  leftover: Leftover;
  /** The catalog app a native server stands in for, when it is overlaid. */
  overlaidAppSlug?: string;
}) {
  const [disconnect, setDisconnect] = createSignal<DisconnectConfirm | null>(
    null
  );
  const [renaming, setRenaming] = createSignal(false);
  const [sharing, setSharing] = createSignal(false);
  const [nameDraft, setNameDraft] = createSignal('');
  const native = useNativeMcpActions();
  const updatePipedream = useUpdatePipedreamConnectionMutation();
  const deletePipedream = useDeletePipedreamConnectionMutation();
  const [attempted, setAttempted] = createSignal(
    props.leftover.kind === 'native-mcp'
      ? readMcpAuthAttempted(props.leftover.url)
      : false
  );
  const [justStarted, setJustStarted] = createSignal(false);
  const { connect: connectPipedream, busy: pipedreamConnectBusy } =
    createPipedreamCatalogConnect({
      entry: () =>
        props.leftover.kind === 'pipedream'
          ? {
              app_slug: props.leftover.appSlug,
              display_name: props.leftover.title,
            }
          : { app_slug: '', display_name: props.leftover.title },
    });

  createEffect(
    on(
      () => {
        const leftover = props.leftover;
        return leftover.kind === 'native-mcp' && leftover.authenticated
          ? leftover.url
          : null;
      },
      (url) => {
        if (url) writeMcpAuthAttempted(url, false);
      }
    )
  );

  const busy = () =>
    native.update.isPending ||
    native.remove.isPending ||
    native.authorize.isPending ||
    updatePipedream.isPending ||
    deletePipedream.isPending ||
    pipedreamConnectBusy();

  const connectionFailed = () => {
    const leftover = props.leftover;
    return (
      leftover.kind === 'native-mcp' &&
      !leftover.authenticated &&
      !justStarted() &&
      attempted()
    );
  };

  const toggle = () => {
    match(props.leftover)
      .with({ kind: 'native-mcp' }, (leftover) => {
        native.update.mutate(
          { url: leftover.url, enabled: !leftover.enabled },
          { onError: () => toast.failure('Failed to update server') }
        );
      })
      .with({ kind: 'pipedream' }, (leftover) => {
        updatePipedream.mutate(
          { app_slug: leftover.appSlug, enabled: !leftover.enabled },
          { onError: () => toast.failure('Failed to update connector') }
        );
      })
      .exhaustive();
  };

  const remove = (connected: boolean) => {
    const leftover = props.leftover;
    const ok = connected ? `Disconnected from ${brand().name}` : 'Removed';
    const fail = connected ? 'Failed to disconnect' : 'Failed to remove';
    match(leftover)
      .with({ kind: 'native-mcp' }, (row) => {
        native.remove.mutate(
          { url: row.url },
          {
            onSuccess: () => toast.success(ok),
            onError: () => toast.failure(fail),
          }
        );
      })
      .with({ kind: 'pipedream' }, (row) => {
        deletePipedream.mutate(
          { app_slug: row.appSlug },
          {
            onSuccess: () => toast.success(ok),
            onError: () => toast.failure(fail),
          }
        );
      })
      .exhaustive();
  };

  const startAuth = () => {
    const leftover = props.leftover;
    if (leftover.kind !== 'native-mcp') return;
    native.startAuth(leftover.url, leftover.title, {
      onStarted: () => {
        setAttempted(true);
        setJustStarted(true);
      },
      onFailed: () => {
        setAttempted(true);
        setJustStarted(false);
      },
    });
  };

  const askRemove = (connected: boolean) =>
    setDisconnect({
      title: connected ? `Disconnect from ${brand().name}` : 'Remove',
      body: connected
        ? `Disconnect ${props.leftover.title}?`
        : `Remove ${props.leftover.title}?`,
      confirmLabel: connected ? 'Disconnect' : 'Remove',
      onConfirm: () => remove(connected),
    });

  const openRename = () => {
    if (props.leftover.kind !== 'native-mcp') return;
    setNameDraft(props.leftover.title);
    setRenaming(true);
  };

  const saveRename = () => {
    const leftover = props.leftover;
    if (leftover.kind !== 'native-mcp') return;
    const name = nameDraft().trim();
    if (!name) return;
    native.update.mutate(
      { url: leftover.url, server_name: name },
      {
        onSuccess: () => setRenaming(false),
        onError: () => toast.failure('Failed to update server'),
      }
    );
  };

  const disconnectItem = (connected = true): ConnectionMenuItem => ({
    label: connected ? 'Disconnect' : 'Remove',
    onSelect: () => askRemove(connected),
    disabled: busy(),
    danger: true,
    icon: 'disconnect',
  });

  const renameItem = (): ConnectionMenuItem => ({
    label: 'Rename',
    onSelect: openRename,
    disabled: busy(),
    icon: 'rename',
  });

  const reconnectItem = (): ConnectionMenuItem => ({
    label: 'Reconnect',
    icon: 'reconnect',
    onSelect: () => {
      match(props.leftover)
        .with({ kind: 'native-mcp' }, () => {
          startAuth();
        })
        .with({ kind: 'pipedream' }, () => {
          fireAndForget(connectPipedream(), 'connections-settings');
        })
        .exhaustive();
    },
    disabled: busy(),
  });

  const shareItem = (): ConnectionMenuItem => ({
    label: t('connectionSharing.share'),
    onSelect: () => setSharing(true),
    icon: 'settings',
  });

  const actions = (): JSX.Element =>
    match(props.leftover)
      .with({ kind: 'native-mcp', authenticated: false }, () => (
        <ConnectionRowActions
          primary={
            <ConnectAction
              label="Connect"
              onClick={startAuth}
              disabled={busy()}
            />
          }
          items={[renameItem(), disconnectItem(false)]}
        />
      ))
      .with({ kind: 'native-mcp', enabled: true }, () => (
        <ConnectionRowActions
          items={[
            {
              label: 'Disable',
              onSelect: toggle,
              disabled: busy(),
              icon: 'disable',
            },
            // Only a server the person added themselves is shared here; an
            // app that connects through its own server is not.
            ...(props.overlaidAppSlug ? [] : [shareItem()]),
            renameItem(),
            reconnectItem(),
            disconnectItem(),
          ]}
        />
      ))
      .with({ kind: 'native-mcp' }, () => (
        <ConnectionRowActions
          primary={
            <ConnectAction
              label="Enable"
              variant="neutral"
              onClick={toggle}
              disabled={busy()}
            />
          }
          items={[renameItem(), reconnectItem(), disconnectItem()]}
        />
      ))
      .with({ kind: 'pipedream', enabled: true }, () => (
        <ConnectionRowActions
          items={[
            {
              label: 'Disable',
              onSelect: toggle,
              disabled: busy(),
              icon: 'disable',
            },
            shareItem(),
            reconnectItem(),
            disconnectItem(),
          ]}
        />
      ))
      .with({ kind: 'pipedream' }, () => (
        <ConnectionRowActions
          primary={
            <ConnectAction
              label="Enable"
              variant="neutral"
              onClick={toggle}
              disabled={busy()}
            />
          }
          items={[shareItem(), reconnectItem(), disconnectItem()]}
        />
      ))
      .exhaustive();

  const status = (): IntegrationStatus => {
    const leftover = props.leftover;
    if (leftover.kind === 'native-mcp' && !leftover.authenticated)
      return 'attention';
    return leftoverDisabled(leftover) ? 'disconnected' : 'connected';
  };

  const row = (): JSX.Element =>
    match(props.leftover)
      .with({ kind: 'native-mcp' }, (item) => (
        <IntegrationListRow
          icon={
            <Show when={props.overlaidAppSlug} fallback={<PlugIcon />}>
              {(appSlug) => (
                <ConnectedAppIcon appSlug={appSlug()} class="size-5" />
              )}
            </Show>
          }
          name={item.title}
          kind="mcp"
          description={
            connectionFailed()
              ? `Last attempt failed · ${item.subtitle}`
              : props.overlaidAppSlug
                ? `Agents can use this app when you ask them to. Nothing is copied into ${brand().name}.`
                : item.subtitle
          }
          categories={leftoverCategories(item, props.overlaidAppSlug)}
          status={status()}
          statusLabel={item.authenticated ? undefined : 'Not connected'}
          muted={status() === 'disconnected'}
        >
          {actions()}
        </IntegrationListRow>
      ))
      .with({ kind: 'pipedream' }, (item) => (
        <IntegrationListRow
          icon={<ConnectedAppIcon appSlug={item.appSlug} class="size-5" />}
          name={item.title}
          kind="mcp"
          description={`Agents can use this app when you ask them to. Nothing is copied into ${brand().name}.`}
          categories={['Agent tools']}
          status={status()}
          muted={status() === 'disconnected'}
        >
          {actions()}
        </IntegrationListRow>
      ))
      .exhaustive();

  return (
    <>
      {row()}
      <DisconnectConfirmDialog
        request={disconnect()}
        onClose={() => setDisconnect(null)}
      />
      <Show
        when={
          sharing() && props.leftover.kind === 'pipedream'
            ? props.leftover.appSlug
            : undefined
        }
      >
        {(appSlug) => (
          <Dialog
            open
            onOpenChange={(open) => !open && setSharing(false)}
            position="center"
            visibleScrim
            class="w-140 max-w-[calc(100vw-2rem)]"
          >
            <Panel depth={2} class="rounded-xl">
              <Panel.Header class="px-6">
                <span class="text-ink text-sm font-semibold">
                  {props.leftover.title}
                </span>
              </Panel.Header>
              <Panel.Body class="max-h-[80vh] overflow-y-auto p-6">
                <Suspense>
                  <ConnectionSharing appSlug={appSlug()} />
                </Suspense>
              </Panel.Body>
            </Panel>
          </Dialog>
        )}
      </Show>
      <Show
        when={
          sharing() &&
          props.leftover.kind === 'native-mcp' &&
          !props.overlaidAppSlug
            ? props.leftover.url
            : undefined
        }
      >
        {(url) => (
          <Dialog
            open
            onOpenChange={(open) => !open && setSharing(false)}
            position="center"
            visibleScrim
            class="w-140 max-w-[calc(100vw-2rem)]"
          >
            <Panel depth={2} class="rounded-xl">
              <Panel.Header class="px-6">
                <span class="text-ink text-sm font-semibold">
                  {props.leftover.title}
                </span>
              </Panel.Header>
              <Panel.Body class="max-h-[80vh] overflow-y-auto p-6">
                <Suspense>
                  <ServerSharing url={url()} />
                </Suspense>
              </Panel.Body>
            </Panel>
          </Dialog>
        )}
      </Show>
      <Dialog
        open={renaming()}
        onOpenChange={(open) => !open && setRenaming(false)}
        position="center"
        visibleScrim
        class="w-100"
      >
        <Panel depth={2} class="rounded-xl">
          <Panel.Header class="px-6">
            <span class="text-ink text-sm font-semibold">Rename</span>
          </Panel.Header>
          <Panel.Body class="p-6 flex flex-col gap-5">
            <label class="flex flex-col gap-1.5">
              <span class="text-xs text-ink-muted">Name</span>
              <input
                type="text"
                class="settings-input w-full"
                value={nameDraft()}
                onInput={(e) => setNameDraft(e.currentTarget.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') saveRename();
                  if (e.key === 'Escape') setRenaming(false);
                }}
              />
            </label>
            <div class="flex justify-end gap-2">
              <Button
                variant="ghost"
                size="sm"
                onClick={() => setRenaming(false)}
              >
                Cancel
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={!nameDraft().trim() || native.update.isPending}
                onClick={saveRename}
              >
                {native.update.isPending ? 'Saving...' : 'Save'}
              </Button>
            </div>
          </Panel.Body>
        </Panel>
      </Dialog>
    </>
  );
}
