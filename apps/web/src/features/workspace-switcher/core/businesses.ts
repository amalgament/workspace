/**
 * The businesses a person can enter from the workspace, in the Amalgament
 * build. Each business is a platform organization (`VITE_ACCOUNT_ORIGIN`)
 * mapped to one workspace team. The browser holds one workspace session at a
 * time, so entering another business goes back through the platform's launch
 * route, which signs the browser in as the right identity there: the person's
 * own account in their organization, a separate support seat in an
 * organization they support as Amalgament staff, or a seat of their own in a
 * client business they manage as an agency.
 *
 * Both lists are read with the platform session cookie; the platform allows
 * this origin, with credentials, on exactly these read routes.
 */

export type Business = {
  id: string;
  name: string;
  /** Entered as Amalgament support (a staff support seat), not as a member. */
  support: boolean;
  /** A client business entered as an agency, through the agency's seat there. */
  agency?: true;
};

export type Listed = { id: string; name: string };

/**
 * Own organizations first, then the ones supported as staff, then client
 * businesses managed as an agency, each once. An organization the person
 * belongs to is entered as themselves even when they could also reach it
 * another way.
 */
export function mergeBusinesses(
  own: readonly Listed[],
  supported: readonly Listed[],
  clients: readonly Listed[] = []
): Business[] {
  const seen = new Set<string>();
  const out: Business[] = [];
  for (const [list, kind] of [
    [own, 'own'],
    [supported, 'support'],
    [clients, 'agency'],
  ] as const) {
    for (const org of list) {
      if (seen.has(org.id)) continue;
      seen.add(org.id);
      out.push({
        id: org.id,
        name: org.name,
        support: kind === 'support',
        ...(kind === 'agency' && { agency: true as const }),
      });
    }
  }
  return out;
}

/** What the workspace knows about its own link to the platform. */
export type CurrentLink = {
  /** The platform organization linked to the current team, when known. */
  platformOrgId?: string | null;
  /** The current team's name, for matching when the id is not known. */
  teamName?: string;
};

/**
 * The business the browser is in now: by the linked organization id when the
 * workspace reports it, else by a unique name match against the team.
 */
export function currentBusinessId(
  businesses: readonly Business[],
  link: CurrentLink
): string | undefined {
  if (link.platformOrgId) {
    const wanted = link.platformOrgId.toLowerCase();
    const byId = businesses.find((b) => b.id.toLowerCase() === wanted);
    if (byId) return byId.id;
  }
  const name = link.teamName?.trim().toLowerCase();
  if (!name) return undefined;
  const byName = businesses.filter((b) => b.name.trim().toLowerCase() === name);
  return byName.length === 1 ? byName[0]?.id : undefined;
}

/** The platform route that signs the browser into this business. */
export function launchUrl(origin: string, orgId: string): string {
  return `${origin}/api/launch/macro?org=${encodeURIComponent(orgId)}`;
}
