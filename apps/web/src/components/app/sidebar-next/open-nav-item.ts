import { t } from '@app/lib/i18n';
import {
  navigateToSidebarView,
  sidebarContent,
} from '@components/app/app-sidebar/sidebar';
import type { useSplitLayout } from '@components/app/split-layout/layout';
import type { SplitContent } from '@components/app/split-layout/layoutManager';
import { toast } from '@core/component/Toast/Toast';
import type { SidebarNextMenuItem } from './nav-items';

type OpenWithSplitFn = ReturnType<typeof useSplitLayout>['openWithSplit'];

/** The split content a rail item opens: its view, or a built app's block. */
export const navItemContent = (item: SidebarNextMenuItem): SplitContent =>
  item.content ?? sidebarContent(item.id, item.params);

/**
 * Open a rail item. Views resume through `navigateToSidebarView`. A built app
 * opens its block the way Cmd+K and Drive open it, focusing a split that
 * already shows it. Shift opens either in a new split.
 */
export function openNavItem(
  item: SidebarNextMenuItem,
  args: { shiftKey: boolean; openWithSplit: OpenWithSplitFn }
): void {
  if (!item.content) {
    navigateToSidebarView({
      viewId: item.id,
      params: item.params,
      shiftKey: args.shiftKey,
      openWithSplit: args.openWithSplit,
      referredFrom: 'sidebar',
    });
    return;
  }

  const result = args.openWithSplit(item.content, {
    referredFrom: 'sidebar',
    preferNewSplit: args.shiftKey,
  });
  if (result.status === 'reused' && result.owner !== result.sourceOwner) {
    toast.alert(t('nav.contentAlreadyOpen'));
  }
}
