import { ListSkeleton } from '@app/components/view-shell/ListSkeleton';
import {
  SettingsCard,
  SettingsSection,
} from '@app/features/settings/primitives';
import { catalogTokenInstructions } from '@app/features/token-connect/instructions';
import { TokenConnectDialog } from '@app/features/token-connect/token-connect-dialog';
import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import { fireAndForget } from '@core/util/fireAndForget';
import { queryReadyGate } from '@queries/gate';
import {
  connectPipedreamAppWithToken,
  usePipedreamConnectedSlugs,
} from '@queries/pipedream-connectors';
import {
  type DomainErrorCode,
  domainErrorCodes,
} from '@service-storage/custom-domains';
import { Button, Input } from '@ui';
import { createSignal, For, Match, Show, Switch } from 'solid-js';
import { DnsProviderList } from '../components/dns-providers';
import { DomainRow, type DomainRowData } from '../components/domain-row';
import {
  type DnsProviderRow,
  dnsHostSummary,
  dnsProviderRows,
  hostnameToDetect,
} from '../core/dns-providers';
import { hostnameFromInput } from '../core/domains';
import {
  checkDomain,
  connectDomain,
  makeDomainPrimary,
  removeDomain,
  useDnsHostQuery,
  useDomainRecheck,
  useDomainsQuery,
} from '../queries/domains';

// The server's own wording says what to fix, except for its internal errors.
const SHOWN_CODES: readonly string[] = domainErrorCodes.filter(
  (code: DomainErrorCode) => code !== 'internal'
);

function failureText(errors: readonly { code: string; message: string }[]) {
  const shown = errors.find((error) => SHOWN_CODES.includes(error.code));
  return shown?.message || t('domains.failed');
}

async function copyText(text: string): Promise<boolean> {
  if (!navigator.clipboard) return false;
  await navigator.clipboard.writeText(text);
  return true;
}

/**
 * The team's Domains settings: connect a hostname, see what DNS it still
 * needs, and choose the primary one published apps are served from. Owners
 * and admins manage them; the server refuses anyone else.
 */
export function DomainsSettings(props: { teamId: string; canManage: boolean }) {
  // Only owners and admins may list them; anyone else would get a refusal.
  const domains = useDomainsQuery(
    () => props.teamId,
    () => props.canManage
  );
  const list = () => (domains.isSuccess ? domains.data : []);
  const [input, setInput] = createSignal('');
  const [connecting, setConnecting] = createSignal(false);
  const [connectError, setConnectError] = createSignal<string>();

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    const hostname = hostnameFromInput(input());
    if (!hostname) return;

    setConnecting(true);
    setConnectError(undefined);
    const result = await connectDomain(props.teamId, hostname);
    setConnecting(false);
    if (result.isErr()) {
      setConnectError(failureText(result.error));
      return;
    }
    setInput('');
  }

  // Laid out with the shared settings primitives so the page matches the
  // other team settings: padded surfaces, section help text above the card,
  // and one row for the field and its button that wraps on a phone.
  return (
    <Switch>
      <Match when={!props.canManage}>
        <SettingsCard>
          <p class="px-4 py-3 text-sm leading-relaxed text-ink-muted">
            {t('domains.onlyAdmins')}
          </p>
        </SettingsCard>
      </Match>
      <Match when={props.canManage}>
        <SettingsSection
          title={t('domains.connectLabel')}
          description={t('domains.aiNote')}
        >
          <form
            class="flex flex-wrap items-center gap-2"
            onSubmit={(event) =>
              fireAndForget(connect(event), 'domain-connect')
            }
          >
            <Input
              // Touch buttons are taller; the field matches them.
              class="min-w-0 flex-1 basis-56 touch:h-9"
              value={input()}
              onInput={(event) => setInput(event.currentTarget.value)}
              placeholder={t('domains.connectPlaceholder')}
              aria-label={t('domains.connectLabel')}
              autocomplete="off"
              spellcheck={false}
            />
            <Button
              type="submit"
              variant="primary"
              class="shrink-0"
              disabled={connecting() || !hostnameFromInput(input())}
            >
              {connecting() ? t('domains.connecting') : t('domains.connect')}
            </Button>
          </form>
          <Show when={connectError()}>
            {(message) => (
              <p role="alert" class="text-sm text-failure-ink">
                {message()}
              </p>
            )}
          </Show>
        </SettingsSection>

        <SettingsCard>
          <Switch>
            <Match when={domains.isPending}>
              <div aria-label={t('domains.loading')} class="space-y-2 p-4">
                <ListSkeleton.Bar class="h-4 w-48" />
                <ListSkeleton.Bar class="h-4 w-32" />
              </div>
            </Match>
            <Match when={domains.isError && !domains.isSuccess}>
              <div class="flex flex-wrap items-center gap-2 px-4 py-3 text-sm">
                <p role="alert" class="text-ink-muted">
                  {t('domains.loadFailed')}
                </p>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() =>
                    fireAndForget(domains.refetch(), 'domains-reload')
                  }
                >
                  {t('domains.retry')}
                </Button>
              </div>
            </Match>
            <Match when={list().length === 0}>
              <p class="px-6 py-8 text-center text-sm text-ink-muted">
                {t('domains.empty')}
              </p>
            </Match>
            <Match when={list().length > 0}>
              <ul class="settings-row-dividers [&>*:not(:last-child)]:after:inset-x-4">
                <For each={list()}>
                  {(domain) => (
                    <DomainRowHost
                      teamId={props.teamId}
                      domain={domain}
                      canManage={props.canManage}
                    />
                  )}
                </For>
              </ul>
            </Match>
          </Switch>
        </SettingsCard>

        <DnsProviders
          teamId={props.teamId}
          hostname={hostnameToDetect(list())}
        />
      </Match>
    </Switch>
  );
}

/**
 * The DNS providers the AI can add a subdomain's record at, shown once a
 * hostname is connected so its DNS host can be told from its nameservers.
 * Connecting is the existing token connect, one click per provider.
 */
function DnsProviders(props: { teamId: string; hostname?: string }) {
  const host = useDnsHostQuery(
    () => props.teamId,
    () => props.hostname
  );
  const connected = usePipedreamConnectedSlugs();
  const [connecting, setConnecting] = createSignal<DnsProviderRow>();
  const view = () => (queryReadyGate(host) ? host.data : undefined);

  return (
    <Show when={props.hostname ? view() : undefined}>
      {(found) => (
        <SettingsSection
          title={t('domains.dnsTitle')}
          description={t('domains.dnsWhy')}
        >
          <SettingsCard>
            <DnsProviderList
              hostname={found().hostname}
              summary={dnsHostSummary(found(), connected.slugs())}
              rows={dnsProviderRows(found(), connected.slugs())}
              onConnect={setConnecting}
            />
          </SettingsCard>
          <Show when={connecting()}>
            {(row) => (
              <TokenConnectDialog
                instructions={catalogTokenInstructions(
                  row().appSlug,
                  row().name
                )}
                open
                onOpenChange={(open) => {
                  if (!open) setConnecting(undefined);
                }}
                onConnect={async (input) => {
                  const failed = await connectPipedreamAppWithToken({
                    appSlug: row().appSlug,
                    serverName: row().name,
                    token: input.token,
                    providerAccount: input.account,
                    purpose: 'keep',
                  });
                  if (!failed) {
                    toast.success(
                      t('domains.dnsConnectedToast', { name: row().name })
                    );
                  }
                  return failed;
                }}
              />
            )}
          </Show>
        </SettingsSection>
      )}
    </Show>
  );
}

/** Mounted only while a hostname waits for DNS, so the checks stop with it. */
function RecheckWhilePending(props: { teamId: string; hostname: string }) {
  useDomainRecheck(
    () => props.teamId,
    () => props.hostname
  );
  return null;
}

function DomainRowHost(props: {
  teamId: string;
  domain: DomainRowData;
  canManage: boolean;
}) {
  const [busy, setBusy] = createSignal(false);
  const [checking, setChecking] = createSignal(false);
  const [error, setError] = createSignal<string>();
  const [confirmingRemove, setConfirmingRemove] = createSignal(false);

  async function check() {
    setChecking(true);
    setError(undefined);
    const result = await checkDomain(props.teamId, props.domain.hostname);
    setChecking(false);
    if (result.isErr()) setError(failureText(result.error));
  }

  async function makePrimary() {
    setBusy(true);
    setError(undefined);
    const result = await makeDomainPrimary(props.teamId, props.domain.hostname);
    setBusy(false);
    if (result.isErr()) setError(failureText(result.error));
  }

  async function remove() {
    setBusy(true);
    setError(undefined);
    const result = await removeDomain(props.teamId, props.domain.hostname);
    setBusy(false);
    setConfirmingRemove(false);
    if (result.isErr()) setError(failureText(result.error));
  }

  return (
    <>
      <Show when={props.canManage && props.domain.state === 'pending'}>
        <RecheckWhilePending
          teamId={props.teamId}
          hostname={props.domain.hostname}
        />
      </Show>
      <DomainRow
        domain={props.domain}
        canManage={props.canManage}
        busy={busy()}
        checking={checking()}
        error={error()}
        confirmingRemove={confirmingRemove()}
        onCheck={() => fireAndForget(check(), 'domain-check')}
        onMakePrimary={() => fireAndForget(makePrimary(), 'domain-primary')}
        onAskRemove={() => setConfirmingRemove(true)}
        onCancelRemove={() => setConfirmingRemove(false)}
        onRemove={() => fireAndForget(remove(), 'domain-remove')}
        onCopy={copyText}
      />
    </>
  );
}
