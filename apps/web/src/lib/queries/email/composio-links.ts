import { useIsAuthenticated } from '@core/context/user';
import { fireAndForget } from '@core/util/fireAndForget';
import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import { emailClient } from '@service-email/client';
import { queryOptions, useQuery } from '@tanstack/solid-query';

const COMPOSIO_LINKS_KEY = ['email', 'composio-links'] as const;

// Composio inboxes sync on an interval (hourly, or daily for a workspace that
// never bought credits), so the last-sync time only needs a periodic reread.
const COMPOSIO_LINKS_STALE_TIME = 60 * 1000;

/**
 * The user's inboxes connected through Composio, with when each last synced.
 * Inboxes with push sync are not listed.
 */
export function useComposioLinksQuery() {
  const authenticated = useIsAuthenticated();
  return useQuery(() => composioLinksQueryOptions(authenticated() === true));
}

function composioLinksQueryOptions(enabled: boolean) {
  return queryOptions({
    queryKey: COMPOSIO_LINKS_KEY,
    queryFn: () => throwOnErr(() => emailClient.listComposioLinks()),
    enabled,
    staleTime: COMPOSIO_LINKS_STALE_TIME,
    refetchInterval: COMPOSIO_LINKS_STALE_TIME,
  });
}

export function invalidateComposioLinks() {
  fireAndForget(
    queryClient.invalidateQueries({ queryKey: COMPOSIO_LINKS_KEY }),
    'invalidate-composio-links'
  );
}

/**
 * Whether `linkId` is an inbox connected through Composio. Uses the list the
 * settings page keeps fresh; a list that cannot be read counts as not
 * Composio.
 */
export async function isComposioLink(linkId: string): Promise<boolean> {
  try {
    const { links } = await queryClient.ensureQueryData(
      composioLinksQueryOptions(true)
    );
    return links.some((link) => link.link_id === linkId);
  } catch {
    return false;
  }
}
