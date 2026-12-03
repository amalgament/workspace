import { t } from '@app/lib/i18n';
import { MobileDrawer } from '@components/app/mobile/MobileDrawer';
import BuildingsIcon from '@icon/system/regular/buildings.svg';
import { For, Show } from 'solid-js';
import type { Business } from '../core/businesses';
import { BusinessRow } from './BusinessMenu';

export type MobileBusinessListProps = {
  businesses: Business[];
  currentId: string | undefined;
  onSelect: (business: Business) => void;
};

/** The phone settings sheet's business section, styled like its groups. */
export function MobileBusinessList(props: MobileBusinessListProps) {
  return (
    <section>
      <h2 class="px-4 pb-2 text-sm font-medium text-ink-muted">
        {t('workspaceSwitcher.businesses')}
      </h2>
      <div class="overflow-hidden rounded-[26px] bg-ink/5 p-1">
        <For each={props.businesses}>
          {(business, index) => (
            <>
              <Show when={index() > 0}>
                <div class="ml-12 mr-3 h-px bg-ink/6" />
              </Show>
              <MobileDrawer.Item
                onClick={() => props.onSelect(business)}
                aria-current={
                  business.id === props.currentId ? 'page' : undefined
                }
                class="min-h-13 gap-3.5 px-3.5 text-base"
              >
                <BuildingsIcon class="size-5 shrink-0" />
                <BusinessRow
                  business={business}
                  current={business.id === props.currentId}
                />
              </MobileDrawer.Item>
            </>
          )}
        </For>
      </div>
    </section>
  );
}
