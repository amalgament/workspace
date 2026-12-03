import { t } from '@app/lib/i18n';
import { Badge, Button } from '@ui';
import { For, Match, Show, Switch } from 'solid-js';
import { match } from 'ts-pattern';
import type { DnsHostSummary, DnsProviderRow } from '../core/dns-providers';

/** Where the domain's DNS is, in one sentence. */
function summaryText(summary: DnsHostSummary, hostname: string): string {
  return match(summary)
    .with({ kind: 'connected' }, ({ name }) =>
      t('domains.dnsAtConnected', { hostname, name })
    )
    .with({ kind: 'connect' }, ({ name }) =>
      t('domains.dnsAtConnect', { hostname, name })
    )
    .with({ kind: 'manual' }, ({ name }) =>
      t('domains.dnsAtManual', { hostname, name })
    )
    .with({ kind: 'unknown' }, () => t('domains.dnsAtUnknown', { hostname }))
    .exhaustive();
}

/**
 * The DNS providers the AI can add a subdomain's record at, each one click
 * to connect, the domain's own provider first.
 */
export function DnsProviderList(props: {
  hostname: string;
  summary: DnsHostSummary;
  rows: readonly DnsProviderRow[];
  onConnect: (row: DnsProviderRow) => void;
}) {
  return (
    <div class="flex flex-col">
      <div class="px-4 py-3">
        <p class="text-sm text-ink-muted">
          {summaryText(props.summary, props.hostname)}
        </p>
      </div>
      <ul class="settings-row-dividers [&>*:not(:last-child)]:after:inset-x-4">
        <For each={props.rows}>
          {(row) => (
            <li class="flex min-w-0 flex-wrap items-center gap-2 px-4 py-2 text-sm touch:min-h-[44px]">
              <span class="min-w-0 truncate font-medium text-ink">
                {row.name}
              </span>
              <Show when={row.suggested}>
                <Badge variant="accent" size="xs">
                  {t('domains.dnsYours')}
                </Badge>
              </Show>
              <div class="ml-auto">
                <Switch>
                  <Match when={row.connected}>
                    <Badge variant="success" size="xs">
                      {t('domains.dnsConnected')}
                    </Badge>
                  </Match>
                  <Match when={!row.connected}>
                    <Button
                      variant={row.suggested ? 'primary' : 'secondary'}
                      size="sm"
                      aria-label={t('domains.dnsConnectName', {
                        name: row.name,
                      })}
                      onClick={() => props.onConnect(row)}
                    >
                      {t('domains.dnsConnect')}
                    </Button>
                  </Match>
                </Switch>
              </div>
            </li>
          )}
        </For>
      </ul>
    </div>
  );
}
