import {
  accountBillingUrl,
  accountOrgUrl,
  accountOrigin,
} from '@core/constant/brand';
import { supportSeatOrgId } from '@core/user/supportSeat';
import { useUserInfoQuery } from '@queries/auth/user-info';
import type { Accessor } from 'solid-js';
import { useTeamPlatformOrgQuery } from './platform-org';

type LinkedOrg = {
  /** The team's linked organization; undefined while it loads. */
  platformOrgId: string | null | undefined;
  /** Undefined while the signed-in account is unknown. */
  supportSeat: boolean | undefined;
};

/**
 * This workspace's organization page on the account site ("Account and
 * billing"): the organization linked to the workspace's own team, and no
 * other. Support seats get it too, to manage members and invite an owner.
 * Undefined while unknown or when the team has no linked organization.
 */
export function accountOrgLink(input: LinkedOrg): string | undefined {
  if (!input.platformOrgId) return undefined;
  return accountOrgUrl(input.platformOrgId);
}

/**
 * Where this workspace's purchase links go (Buy credits, Add credits, Open
 * billing): the billing tab of the same organization. Undefined, so no
 * purchase shows, while that is unknown, when the team has no linked
 * organization, and for an Amalgament support seat, which never buys credit
 * for the business it is helping.
 */
export function accountBillingLink(input: LinkedOrg): string | undefined {
  if (input.supportSeat !== false) return undefined;
  if (!input.platformOrgId) return undefined;
  return accountBillingUrl(input.platformOrgId);
}

/** The signed-in member's linked organization and support standing. */
function useLinkedOrg(): Accessor<LinkedOrg> {
  const userInfo = useUserInfoQuery();
  const linkedOrg = useTeamPlatformOrgQuery(
    () => accountOrigin() !== undefined
  );

  return () => {
    const user = userInfo.isSuccess ? userInfo.data : undefined;
    const supportSeat = user
      ? (user.amalgament?.supportSeat ?? false) ||
        supportSeatOrgId(user.email) !== undefined
      : undefined;

    return {
      platformOrgId: linkedOrg.isSuccess ? linkedOrg.data : undefined,
      supportSeat,
    };
  };
}

/** {@link accountOrgLink} for the signed-in member of this workspace. */
export function useAccountOrgUrl(): Accessor<string | undefined> {
  const linked = useLinkedOrg();
  return () => accountOrgLink(linked());
}

/** {@link accountBillingLink} for the signed-in member of this workspace. */
export function useAccountBillingUrl(): Accessor<string | undefined> {
  const linked = useLinkedOrg();
  return () => accountBillingLink(linked());
}
