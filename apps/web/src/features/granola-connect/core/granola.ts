/** Granola's Pipedream app; connecting it is all the setup call import needs. */
export const GRANOLA_APP_SLUG = 'granola';
/**
 * Granola's MCP server, the Granola a Composio deployment connects. It gives
 * the AI Granola's tools; meeting import reads Granola's API through the
 * Pipedream app above, so this one imports nothing.
 */
export const GRANOLA_MCP_APP_SLUG = 'granola_mcp';
export const GRANOLA_DISPLAY_NAME = 'Granola';
/** Pipedream's directory logo for Granola (proxied by `PipedreamConnectorIcon`). */
export const GRANOLA_ICON_URL =
  'https://assets.pipedream.net/s.v0/app_YMhwDy/logo/orig';

/** Which Granola this deployment connects: one that imports meetings as
 * calls, or one the AI can use. */
export type GranolaKind = 'import' | 'ai';

export type GranolaConnectionStatus =
  | 'connected'
  | 'disabled'
  | 'available'
  | 'unavailable';

/** What each kind of Granola does, in the words its rows show. */
export const GRANOLA_DESCRIPTIONS: Record<GranolaKind, string> = {
  import:
    'Import Granola meetings into Calls to make transcripts available to agents and team-level memory.',
  ai: "Let agents read your Granola meetings and notes. Meetings aren't imported into Calls.",
};

/** The Granola the connectable catalog offers, if any. */
export function granolaKind(
  entries: readonly { app_slug: string }[]
): GranolaKind | undefined {
  if (entries.some((entry) => entry.app_slug === GRANOLA_APP_SLUG))
    return 'import';
  if (entries.some((entry) => entry.app_slug === GRANOLA_MCP_APP_SLUG))
    return 'ai';
  return undefined;
}

/** The app slug a Granola of `kind` connects and is stored under. */
export function granolaSlug(kind: GranolaKind): string {
  return kind === 'ai' ? GRANOLA_MCP_APP_SLUG : GRANOLA_APP_SLUG;
}

/**
 * An enabled connection of `slug` is connected; a disabled one only needs
 * re-enabling.
 */
export function granolaConnectionStatus(
  connections: readonly { app_slug: string; enabled: boolean }[],
  slug: string = GRANOLA_APP_SLUG
): GranolaConnectionStatus {
  const granola = connections.filter((c) => c.app_slug === slug);
  if (granola.some((c) => c.enabled)) return 'connected';
  return granola.length ? 'disabled' : 'available';
}
