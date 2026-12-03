import { LogoStack } from '@app/features/sidebar-promotion/components/logo-stack';
import { tokenInstructionsFor } from '@app/features/token-connect/instructions';
import { TokenConnectDialog } from '@app/features/token-connect/token-connect-dialog';
import { toast } from '@core/component/Toast/Toast';
import { fireAndForget } from '@core/util/fireAndForget';
import CaretRightIcon from '@icon/system/regular/caret-right.svg';
import PlugIcon from '@icon/system/regular/plug.svg';
import type { WorkspaceImportSource } from '@service-cognition/import';
import { ActionDialogShell, Checkbox, Dialog } from '@ui';
import { createSignal, For, type JSX, Show } from 'solid-js';
import { Dynamic } from 'solid-js/web';
import { match } from 'ts-pattern';
import { ProviderRow, type ProviderRowState } from '../components/provider-row';
import { SecurityNote } from '../components/security-note';
import { useConnectorImport } from '../context/connector-import-context';
import {
  agentImportHandoff,
  importsWithMapping,
  mappingImportHandoff,
} from '../core/agent-handoff';
import { importSourceFor } from '../core/catalog';
import { isWorkspaceSource } from '../core/everything';
import type {
  ImportCategoryConfig,
  ImportIcon,
  ImportProvider,
} from '../core/providers';
import { EverythingProgressView } from './everything-progress';

/** Another way in that does not go through a connector, e.g. a CSV upload. */
export type ImportAlternative = {
  icon: (props: JSX.SvgSVGAttributes<SVGSVGElement>) => JSX.Element;
  label: string;
  description: string;
  /** `opener` is the card button, for the next dialog to return focus to. */
  onSelect(opener?: HTMLButtonElement): void;
};

export function ConnectorImportDialog(props: {
  config: ImportCategoryConfig;
  open: boolean;
  onOpenChange(open: boolean): void;
  /** Focus returns here on close; the card sits outside Dialog's trigger. */
  opener?: HTMLElement;
  /** Ways in that skip connectors, e.g. a CSV or local upload. */
  alternatives?: readonly ImportAlternative[];
}): JSX.Element {
  let content: HTMLDivElement | undefined;
  return (
    <Dialog
      open={props.open}
      onOpenChange={props.onOpenChange}
      position="center"
      class="w-120"
      visibleScrim
      contentRef={(element) => {
        content = element;
      }}
      onCloseAutoFocus={(event) => {
        event.preventDefault();
        props.opener?.focus();
      }}
    >
      <Show when={props.open}>
        <ImportDialogBody
          config={props.config}
          container={() => content}
          alternatives={props.alternatives}
          onClose={() => props.onOpenChange(false)}
        />
      </Show>
    </Dialog>
  );
}

function ImportDialogBody(props: {
  config: ImportCategoryConfig;
  container: () => HTMLElement | undefined;
  /** Ways in that skip connectors, e.g. a CSV or local upload. */
  alternatives?: readonly ImportAlternative[];
  onClose(): void;
}): JSX.Element {
  const context = useConnectorImport();
  const connections = context.createConnections();
  const [connecting, setConnecting] = createSignal<string>();
  const [handingOff, setHandingOff] = createSignal(false);
  // The app whose token dialog is open, for apps that connect with a token.
  const [tokenProvider, setTokenProvider] = createSignal<ImportProvider>();
  // The workspace a one-click import was started for; its progress replaces
  // the app list.
  const [everything, setEverything] = createSignal<{
    provider: ImportProvider;
    source: WorkspaceImportSource;
  }>();

  function rowState(provider: ImportProvider): ProviderRowState {
    if (connecting() === provider.appSlug) return 'connecting';
    if (!connections.ready()) return 'unknown';
    return connections.connected().has(provider.appSlug)
      ? 'connected'
      : 'disconnected';
  }

  // Connecting to import defaults to disconnecting once it is done, so the
  // app's grant does not outlive the import; the person may keep it.
  const [disconnectAfter, setDisconnectAfter] = createSignal(true);
  const purpose = () => (disconnectAfter() ? 'one_time_import' : 'keep');

  async function connect(provider: ImportProvider) {
    if (connecting()) return;
    if (tokenInstructionsFor(provider.appSlug)) {
      setTokenProvider(provider);
      return;
    }
    setConnecting(provider.appSlug);
    try {
      const outcome = await context.connect(
        {
          appSlug: provider.appSlug,
          name: provider.name,
          mcpUrl: provider.mcpUrl,
        },
        props.container(),
        purpose()
      );
      if (outcome === 'unsupported') {
        toast.failure('Connectors are not available on this deployment');
      }
    } catch {
      toast.failure(`Couldn't connect ${provider.name}`);
    } finally {
      setConnecting(undefined);
    }
  }

  // Every import runs in an agent chat that opens in a split beside the view.
  async function startImport(provider: ImportProvider) {
    if (handingOff()) return;
    setHandingOff(true);
    try {
      await context.startAgentImport(
        agentImportHandoff(props.config, provider)
      );
      props.onClose();
    } finally {
      setHandingOff(false);
    }
  }

  // Connected apps outside the catalog have no importer of their own, so
  // each imports through a mapping.
  const otherApps = (): ImportProvider[] =>
    [...connections.connected()]
      .filter((appSlug) => !importSourceFor(appSlug))
      .sort()
      .map((appSlug) => ({
        appSlug,
        name: appName(appSlug),
        detail: 'Import with a mapping you approve',
        icon: PlugIcon as ImportIcon,
      }));

  async function startMappingImport(provider: ImportProvider) {
    if (handingOff()) return;
    setHandingOff(true);
    try {
      await context.startAgentImport(mappingImportHandoff(provider));
      props.onClose();
    } finally {
      setHandingOff(false);
    }
  }

  // One click: everything comes over with no AI and no review.
  async function importEverything(
    provider: ImportProvider,
    source: WorkspaceImportSource
  ) {
    if (handingOff()) return;
    setHandingOff(true);
    try {
      const failed = await context.importEverything(source);
      if (failed) {
        toast.failure(
          match(failed)
            .with(
              { kind: 'busy' },
              () => `An import from ${provider.name} is already running`
            )
            .with(
              { kind: 'failed' },
              () => `Couldn't start the ${provider.name} import`
            )
            .exhaustive()
        );
        if (failed.kind === 'failed') return;
      }
      setEverything({ provider, source });
    } finally {
      setHandingOff(false);
    }
  }

  return (
    // The `contents` wrapper hides this shell from Dialog's surface reset.
    <div class="contents">
      <ActionDialogShell
        hideBorder
        class="max-h-[85dvh] rounded-[24px] bg-transparent"
      >
        <Show when={everything()} fallback={<ProviderList />}>
          {(started) => (
            <EverythingProgressView
              provider={started().provider}
              source={started().source}
              onClose={props.onClose}
            />
          )}
        </Show>
      </ActionDialogShell>
      <Show when={tokenProvider()}>
        {(provider) => (
          <Show when={tokenInstructionsFor(provider().appSlug)}>
            {(instructions) => (
              <TokenConnectDialog
                instructions={instructions()}
                open
                onOpenChange={(open) => {
                  if (!open) setTokenProvider(undefined);
                }}
                onConnect={(input) =>
                  context.connectWithToken(
                    { appSlug: provider().appSlug, name: provider().name },
                    input,
                    purpose()
                  )
                }
              />
            )}
          </Show>
        )}
      </Show>
    </div>
  );

  function ProviderList() {
    return (
      <ActionDialogShell.Body class="space-y-4">
        <ActionDialogShell.Header>
          <LogoStack
            logos={props.config.providers}
            class="mb-3 [--logo-stack-separator:var(--color-dialog)]"
          />
          <ActionDialogShell.Title>
            {props.config.action}
          </ActionDialogShell.Title>
          <ActionDialogShell.Description>
            {props.config.dialogDescription}
          </ActionDialogShell.Description>
        </ActionDialogShell.Header>
        <div class="flex flex-col gap-1">
          <Checkbox
            class="flex items-center gap-3 text-sm"
            checked={disconnectAfter()}
            onChange={setDisconnectAfter}
          >
            <Checkbox.Control />
            <Checkbox.Label>
              Disconnect each app I connect here a day after its import finishes
            </Checkbox.Label>
          </Checkbox>
          <p class="text-xs text-ink-muted">
            A failed or cancelled import keeps the app connected so you can
            retry. The app may still list the authorization in its own settings;
            remove it there to revoke access completely.
          </p>
        </div>
        <ul
          class="rounded-2xl bg-ink/3 px-3 py-1"
          aria-label={`Apps to ${props.config.action.toLowerCase()} from`}
        >
          <For each={props.config.providers}>
            {(provider) => (
              <ProviderRow
                provider={provider}
                state={rowState(provider)}
                disabled={
                  handingOff() ||
                  (connecting() !== undefined &&
                    connecting() !== provider.appSlug)
                }
                onConnect={() =>
                  fireAndForget(connect(provider), 'connector-import.connect')
                }
                withMapping={importsWithMapping(provider)}
                onImport={() =>
                  fireAndForget(startImport(provider), 'connector-import.start')
                }
                onImportEverything={
                  isWorkspaceSource(provider.ledger)
                    ? () => {
                        const source = provider.ledger;
                        if (!isWorkspaceSource(source)) return;
                        fireAndForget(
                          importEverything(provider, source),
                          'connector-import.everything'
                        );
                      }
                    : undefined
                }
              />
            )}
          </For>
        </ul>
        <Show when={otherApps().length > 0}>
          <ul
            class="rounded-2xl bg-ink/3 px-3 py-1"
            aria-label="Other connected apps"
          >
            <For each={otherApps()}>
              {(provider) => (
                <ProviderRow
                  provider={provider}
                  state="connected"
                  withMapping
                  disabled={handingOff()}
                  onConnect={() => undefined}
                  onImport={() =>
                    fireAndForget(
                      startMappingImport(provider),
                      'connector-import.mapping'
                    )
                  }
                />
              )}
            </For>
          </ul>
        </Show>
        <Show when={props.alternatives?.length}>
          <div class="flex flex-col gap-2">
            <For each={props.alternatives}>
              {(alternative) => (
                <button
                  type="button"
                  class="flex w-full items-center gap-3 rounded-2xl bg-ink/3 px-3 py-3 text-left hover:bg-ink/5 focus-visible:outline-accent"
                  onClick={() => {
                    props.onClose();
                    alternative.onSelect();
                  }}
                >
                  <Dynamic
                    component={alternative.icon}
                    class="size-5 shrink-0 text-ink-muted"
                    aria-hidden="true"
                  />
                  <span class="min-w-0 flex-1">
                    <span class="block text-sm font-medium text-ink">
                      {alternative.label}
                    </span>
                    <span class="block text-xs text-ink-muted">
                      {alternative.description}
                    </span>
                  </span>
                  <CaretRightIcon
                    class="size-4 text-ink-extra-muted"
                    aria-hidden="true"
                  />
                </button>
              )}
            </For>
          </div>
        </Show>
        <SecurityNote />
      </ActionDialogShell.Body>
    );
  }
}

/** A readable name for an app known only by its slug (`google_sheets`). */
function appName(appSlug: string): string {
  const words = appSlug
    .replace(/_oauth$/, '')
    .split(/[_-]+/)
    .filter(Boolean);
  return words
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');
}
