import { useSoup } from '@app/features/next-soup/soup-context';
import { SoupViewList } from '@app/features/next-soup/soup-view/soup-view';
import { useSoupView } from '@app/features/next-soup/soup-view/soup-view-context';
import { useApplyPreset } from '@app/features/next-soup/soup-view/soup-view-tabs';
import { batch } from 'solid-js';

/**
 * The user's skills, listed by the Agents list view's `skills` preset in the
 * split's own collection state, with that preset's empty state. The split must
 * show the `agents` component, which is what makes it the `agents` list view.
 */
export function SkillsPage() {
  const soup = useSoup();
  const soupView = useSoupView();
  const { applyTabPreset } = useApplyPreset();
  batch(() => {
    soupView.initialize({});
    soup.sort.setAll(['updated_at']);
    applyTabPreset('agents', 'skills');
  });
  return (
    <div class="relative flex size-full min-h-0 flex-col">
      {/* The page shows one tab of the list view, so its tab keys stay off. */}
      <SoupViewList disableTabHotkeys />
    </div>
  );
}
