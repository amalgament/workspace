import { accountOrigin } from '@core/constant/brand';
import {
  amalgamentSurfaces,
  isFeatureEnabled,
} from '@core/constant/featureFlags';
import { supportSeatOrgId } from '@core/user/supportSeat';
import { useUserInfoQuery } from '@queries/auth/user-info';
import { useAccountOrgUrl } from '@queries/team/account-billing';
import { useCurrentTeamQuery } from '@queries/team/teams';
import { useQuery } from '@tanstack/solid-query';
import { type Accessor, createMemo } from 'solid-js';
import {
  type Business,
  currentBusinessId,
  launchUrl,
} from '../core/businesses';
import { businessesQueryOptions } from '../queries/businesses';
import { goToBusiness } from './navigate';

export type WorkspaceSwitcher = {
  /** Every business this person can enter; empty when there is no switcher. */
  businesses: Accessor<Business[]>;
  /** The business the browser is in now, when it can be told. */
  currentId: Accessor<string | undefined>;
  /** The current business's name (the platform's, else the team's). */
  currentName: Accessor<string | undefined>;
  /** Whether there is somewhere else to go. */
  canSwitch: Accessor<boolean>;
  /** Signed in as an Amalgament staff support seat. */
  supportSeat: Accessor<boolean>;
  /**
   * This workspace's organization page on the account site ("Account and
   * billing"), for support seats too; unset when there is none to open.
   */
  accountUrl: Accessor<string | undefined>;
  /**
   * The account site's client businesses page ("Add a client business"):
   * anyone may manage client businesses as an agency. Unset off Amalgament,
   * and for a support seat.
   */
  addClientUrl: Accessor<string | undefined>;
  /** Leaves for the platform launch of another business. */
  enter: (business: Business) => void;
};

/** The platform origin when the Amalgament surfaces are on, else nothing. */
function switcherOrigin(): string | undefined {
  return isFeatureEnabled(amalgamentSurfaces) ? accountOrigin() : undefined;
}

/**
 * The business switcher's state. Every query read is gated on its status, so
 * nothing here suspends the chrome it is mounted in.
 */
export function useWorkspaceSwitcher(): WorkspaceSwitcher {
  const userInfo = useUserInfoQuery();
  const team = useCurrentTeamQuery(() => isFeatureEnabled(amalgamentSurfaces));
  const orgUrl = useAccountOrgUrl();

  const user = () => (userInfo.isSuccess ? userInfo.data : undefined);
  const teamName = () => (team.isSuccess ? team.data?.team.name : undefined);

  // The account answer's explicit link, else what a seat's address names.
  const platformOrgId = () =>
    user()?.amalgament?.platformOrgId ?? supportSeatOrgId(user()?.email);
  const supportSeat = () =>
    isFeatureEnabled(amalgamentSurfaces) &&
    (user()?.amalgament?.supportSeat ??
      supportSeatOrgId(user()?.email) !== undefined);
  // Undefined until the account is known, so the list waits for it.
  const resolvedSupportSeat = () => (user() ? supportSeat() : undefined);
  const list = useQuery(() =>
    businessesQueryOptions(switcherOrigin(), resolvedSupportSeat())
  );
  const businesses = createMemo<Business[]>(() =>
    list.isSuccess ? list.data : []
  );
  const currentId = () =>
    currentBusinessId(businesses(), {
      platformOrgId: platformOrgId(),
      teamName: teamName(),
    });
  const currentName = () =>
    businesses().find((b) => b.id === currentId())?.name ?? teamName();

  return {
    businesses,
    currentId,
    currentName,
    canSwitch: () => businesses().some((b) => b.id !== currentId()),
    supportSeat,
    accountUrl: () => (switcherOrigin() ? orgUrl() : undefined),
    addClientUrl: () => {
      const origin = switcherOrigin();
      return origin && !supportSeat() ? `${origin}/agency` : undefined;
    },
    enter: (business) => {
      const origin = switcherOrigin();
      if (!origin || business.id === currentId()) return;
      goToBusiness(launchUrl(origin, business.id));
    },
  };
}
