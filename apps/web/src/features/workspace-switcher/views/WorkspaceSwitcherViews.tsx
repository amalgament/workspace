import { Show } from 'solid-js';
import { BusinessMenu } from '../components/BusinessMenu';
import { MobileBusinessList } from '../components/MobileBusinessList';
import { SupportBanner } from '../components/SupportBanner';
import { useWorkspaceSwitcher } from '../primitives/use-workspace-switcher';

/**
 * The rail's business menu: other businesses to switch to, this business's
 * page on the account site, and adding a client business. Renders nothing
 * with none of them.
 */
export function RailBusinessSwitcher() {
  const switcher = useWorkspaceSwitcher();
  return (
    <Show
      when={
        switcher.canSwitch() || switcher.accountUrl() || switcher.addClientUrl()
      }
    >
      <BusinessMenu
        businesses={switcher.businesses()}
        currentId={switcher.currentId()}
        currentName={switcher.currentName()}
        accountUrl={switcher.accountUrl()}
        addClientUrl={switcher.addClientUrl()}
        onSelect={switcher.enter}
      />
    </Show>
  );
}

/** The phone settings sheet's business section. */
export function MobileBusinessSwitcher() {
  const switcher = useWorkspaceSwitcher();
  return (
    <Show when={switcher.canSwitch()}>
      <MobileBusinessList
        businesses={switcher.businesses()}
        currentId={switcher.currentId()}
        onSelect={switcher.enter}
      />
    </Show>
  );
}

/** "You're in <business> as Amalgament support", while that is true. */
export function SupportSeatBanner() {
  const switcher = useWorkspaceSwitcher();
  return (
    <Show when={switcher.supportSeat()}>
      <SupportBanner business={switcher.currentName()} />
    </Show>
  );
}
