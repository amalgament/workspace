import { ListSkeleton } from '@app/components/view-shell/ListSkeleton';
import { t } from '@app/lib/i18n';
import { For } from 'solid-js';

/** Saved-list rows as shimmering placeholders while they load. */
export function ListsSkeleton() {
  return (
    <ListSkeleton.Root label={t('prospecting.loading')}>
      <For each={[0, 1, 2]}>
        {() => (
          <div class="flex min-h-14 flex-col justify-center gap-2 px-4 py-3">
            <ListSkeleton.Bar class="h-3 w-40 max-w-full" />
            <ListSkeleton.Bar class="h-2.5 w-56 max-w-full" />
          </div>
        )}
      </For>
    </ListSkeleton.Root>
  );
}
