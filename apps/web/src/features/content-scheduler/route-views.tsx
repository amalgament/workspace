import { useFeatureFlag } from '@app/lib/analytics/posthog';
import {
  RedirectSplit,
  usePageViewTracking,
  withAuth,
} from '@components/app/split-layout/split-router/app-route-shell';
import { SplitPanel } from '@components/app/split-panel';
import { enableContentScheduler } from '@core/constant/featureFlags';
import { isTouchDevice } from '@core/mobile/isTouchDevice';
import { Show } from 'solid-js';
import { ContentView } from './views/content-view';
import { MobileContentView } from './views/mobile/content-view';

function TrackedContentView() {
  usePageViewTracking('content');
  return (
    <SplitPanel.Root>
      <SplitPanel.Body>
        <Show when={isTouchDevice()} fallback={<ContentView />}>
          <MobileContentView />
        </Show>
      </SplitPanel.Body>
    </SplitPanel.Root>
  );
}

/** `/content`; a deep link with the flag off goes Home once it resolves. */
export const ContentRouteView = withAuth(() => {
  const flag = useFeatureFlag(enableContentScheduler);
  return (
    <Show
      when={flag().enabled}
      fallback={
        <Show when={!flag().loading}>
          <RedirectSplit to={{ type: 'component', id: 'home' }} />
        </Show>
      }
    >
      <TrackedContentView />
    </Show>
  );
});
