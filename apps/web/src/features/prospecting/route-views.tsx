import { useFeatureFlag } from '@app/lib/analytics/posthog';
import {
  RedirectSplit,
  usePageViewTracking,
  withAuth,
} from '@components/app/split-layout/split-router/app-route-shell';
import { SplitPanel } from '@components/app/split-panel';
import { enableProspecting } from '@core/constant/featureFlags';
import { Show } from 'solid-js';
import { ProspectingView } from './views/prospecting-view';

function TrackedProspectingView() {
  usePageViewTracking('prospecting');
  return (
    <SplitPanel.Root>
      <SplitPanel.Body>
        <ProspectingView />
      </SplitPanel.Body>
    </SplitPanel.Root>
  );
}

/** `/prospecting`; a deep link with the flag off goes Home once it resolves. */
export const ProspectingRouteView = withAuth(() => {
  const flag = useFeatureFlag(enableProspecting);
  return (
    <Show
      when={flag().enabled}
      fallback={
        <Show when={!flag().loading}>
          <RedirectSplit to={{ type: 'component', id: 'home' }} />
        </Show>
      }
    >
      <TrackedProspectingView />
    </Show>
  );
});
