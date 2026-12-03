import { t } from '@app/lib/i18n';
import CopyIcon from '@icon/system/regular/copy.svg';
import { Badge, Button, CopyButton } from '@ui';
import { For, Show } from 'solid-js';
import { type DnsRecord, type DomainState, recordRows } from '../core/domains';

export type DomainRowData = {
  hostname: string;
  state: DomainState;
  primary: boolean;
  records: DnsRecord[];
  lines: string[];
};

/**
 * One connected hostname: its state, whether it is primary, its actions,
 * and while it waits for DNS, the records to add with copy buttons.
 */
export function DomainRow(props: {
  domain: DomainRowData;
  canManage: boolean;
  busy: boolean;
  checking: boolean;
  error?: string;
  confirmingRemove: boolean;
  onCheck: () => void;
  onMakePrimary: () => void;
  onAskRemove: () => void;
  onCancelRemove: () => void;
  onRemove: () => void;
  onCopy: (text: string) => Promise<boolean>;
}) {
  const live = () => props.domain.state === 'active';
  const rows = () => recordRows(props.domain.records, props.domain.hostname);

  return (
    <li class="flex min-w-0 flex-col gap-3 px-4 py-3 text-sm">
      <div class="flex flex-wrap items-center gap-2">
        <span class="min-w-0 truncate text-sm font-medium text-ink">
          {props.domain.hostname}
        </span>
        <Badge variant={live() ? 'success' : 'secondary'} size="xs">
          {live() ? t('domains.stateLive') : t('domains.stateWaiting')}
        </Badge>
        <Show when={props.domain.primary}>
          <Badge variant="accent" size="xs">
            {t('domains.primary')}
          </Badge>
        </Show>
        <Show when={props.canManage}>
          <div class="ml-auto flex flex-wrap items-center gap-1">
            <Button
              variant="ghost"
              size="sm"
              disabled={props.busy || props.checking}
              onClick={() => props.onCheck()}
            >
              {props.checking ? t('domains.checking') : t('domains.checkAgain')}
            </Button>
            <Show when={live() && !props.domain.primary}>
              <Button
                variant="ghost"
                size="sm"
                disabled={props.busy}
                onClick={() => props.onMakePrimary()}
              >
                {t('domains.makePrimary')}
              </Button>
            </Show>
            <Show when={!props.confirmingRemove}>
              <Button
                variant="danger-ghost"
                size="sm"
                disabled={props.busy}
                onClick={() => props.onAskRemove()}
              >
                {t('domains.remove')}
              </Button>
            </Show>
          </div>
        </Show>
      </div>

      <Show when={props.confirmingRemove}>
        <div class="flex flex-wrap items-center gap-2">
          <p class="mr-auto text-ink">
            {t('domains.removeConfirm', { hostname: props.domain.hostname })}
          </p>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => props.onCancelRemove()}
          >
            {t('domains.removeKeep')}
          </Button>
          <Button
            variant="danger"
            size="sm"
            disabled={props.busy}
            onClick={() => props.onRemove()}
          >
            {t('domains.remove')}
          </Button>
        </div>
      </Show>

      <Show when={!live()}>
        <div class="space-y-2">
          <Show when={rows().length > 0}>
            <p class="text-ink-muted">{t('domains.recordsHint')}</p>
            <ul class="space-y-2" data-testid="domain-records">
              <For each={rows()}>
                {(row) => (
                  <li class="space-y-1 rounded-lg border border-edge-muted p-3">
                    <div class="flex items-center gap-2">
                      <span class="w-14 shrink-0 text-xs text-ink-muted">
                        {t('domains.recordType')}
                      </span>
                      <span class="font-mono text-xs">{row.kind}</span>
                    </div>
                    <RecordField
                      label={t('domains.recordName')}
                      value={row.name}
                      note={
                        row.host === row.name
                          ? undefined
                          : t('domains.recordHost', { host: row.host })
                      }
                      copyLabel={t('domains.copyName')}
                      onCopy={props.onCopy}
                    />
                    <RecordField
                      label={t('domains.recordValue')}
                      value={row.value}
                      copyLabel={t('domains.copyValue')}
                      onCopy={props.onCopy}
                    />
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <For each={props.domain.lines}>
            {(line) => <p class="text-ink-muted">{line}</p>}
          </For>
        </div>
      </Show>

      <Show when={props.error}>
        {(message) => (
          <p role="alert" class="text-failure-ink">
            {message()}
          </p>
        )}
      </Show>
    </li>
  );
}

function RecordField(props: {
  label: string;
  value: string;
  note?: string;
  copyLabel: string;
  onCopy: (text: string) => Promise<boolean>;
}) {
  return (
    <div class="flex items-start gap-2">
      <span class="w-14 shrink-0 pt-1 text-xs text-ink-muted">
        {props.label}
      </span>
      <div class="min-w-0 flex-1">
        <p class="font-mono text-xs break-all text-ink">{props.value}</p>
        <Show when={props.note}>
          {(note) => <p class="text-xs text-ink-muted">{note()}</p>}
        </Show>
      </div>
      <CopyButton
        variant="ghost"
        size="icon-sm"
        aria-label={props.copyLabel}
        icon={<CopyIcon class="size-4" />}
        onClick={() => props.onCopy(props.value)}
      />
    </div>
  );
}
