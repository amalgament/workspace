import { t } from '@app/lib/i18n';
import { openExternalUrl } from '@core/util/url';
import BuildingsIcon from '@icon/system/regular/buildings.svg';
import CheckIcon from '@icon/system/regular/check.svg';
import { Badge, Dropdown } from '@ui';
import { For, Show } from 'solid-js';
import type { Business } from '../core/businesses';

export type BusinessMenuProps = {
  businesses: Business[];
  currentId: string | undefined;
  currentName: string | undefined;
  /** This business's page on the account site; unset, no such item. */
  accountUrl?: string;
  /** The account site's client businesses page; unset, no such item. */
  addClientUrl?: string;
  onSelect: (business: Business) => void;
};

/** One business row: its name, a Support or Agency badge, and a check when current. */
function BusinessRow(props: { business: Business; current: boolean }) {
  return (
    <>
      <span class="min-w-0 flex-1 truncate text-ink">
        {props.business.name}
      </span>
      <Show when={props.business.support}>
        <Badge variant="outline" size="xs">
          {t('workspaceSwitcher.supportBadge')}
        </Badge>
      </Show>
      <Show when={props.business.agency}>
        <Badge variant="outline" size="xs">
          {t('workspaceSwitcher.agencyBadge')}
        </Badge>
      </Show>
      <Show when={props.current}>
        <CheckIcon class="size-4 shrink-0 text-ink-muted" />
      </Show>
    </>
  );
}

/**
 * The rail's business menu: the current business's initial as the trigger,
 * every business the person can enter as items.
 */
export function BusinessMenu(props: BusinessMenuProps) {
  const initial = () => props.currentName?.trim().slice(0, 1).toUpperCase();
  return (
    <Dropdown placement="right-start" gutter={6}>
      <Dropdown.Trigger
        aria-label={t('workspaceSwitcher.switchBusiness')}
        variant="ghost"
        size="icon-md"
        class="size-10 shrink-0 cursor-default rounded-xl"
        tooltip={{
          content: props.currentName
            ? t('workspaceSwitcher.currentBusiness', {
                business: props.currentName,
              })
            : t('workspaceSwitcher.switchBusiness'),
          placement: 'right',
        }}
        draggable={false}
        data-sidebar-next-item="business"
      >
        <Show when={initial()} fallback={<BuildingsIcon class="size-5" />}>
          {(letter) => (
            <span class="flex size-6 items-center justify-center rounded-md bg-ink/8 text-xs font-semibold text-ink">
              {letter()}
            </span>
          )}
        </Show>
      </Dropdown.Trigger>
      <Dropdown.Content class="min-w-[16rem] max-w-[22rem]">
        <Dropdown.Group>
          <Dropdown.GroupLabel>
            {t('workspaceSwitcher.businesses')}
          </Dropdown.GroupLabel>
          <For each={props.businesses}>
            {(business) => (
              <Dropdown.Item
                class="gap-2"
                aria-current={
                  business.id === props.currentId ? 'page' : undefined
                }
                onSelect={() => props.onSelect(business)}
              >
                <BusinessRow
                  business={business}
                  current={business.id === props.currentId}
                />
              </Dropdown.Item>
            )}
          </For>
        </Dropdown.Group>
        <Show when={props.accountUrl || props.addClientUrl}>
          <Dropdown.Separator class="my-1 h-px bg-edge-divider" />
        </Show>
        <Show when={props.addClientUrl}>
          {(url) => (
            <Dropdown.Item onSelect={() => openExternalUrl(url())}>
              {t('workspaceSwitcher.addClientBusiness')}
            </Dropdown.Item>
          )}
        </Show>
        <Show when={props.accountUrl}>
          {(url) => (
            <Dropdown.Item onSelect={() => openExternalUrl(url())}>
              {t('workspaceSwitcher.accountAndBilling')}
            </Dropdown.Item>
          )}
        </Show>
      </Dropdown.Content>
    </Dropdown>
  );
}

export { BusinessRow };
