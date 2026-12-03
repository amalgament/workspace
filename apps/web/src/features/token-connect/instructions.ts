/**
 * How to make a token for each tool that connects with an API key or token
 * instead of a sign-in. One entry per tool, keyed by its connected-app slug
 * (the Composio toolkit slug). The token goes to the connections provider
 * and nowhere else; the copy says so plainly.
 */
export type TokenPermission = {
  /** The permission or scope exactly as the tool names it. */
  name: string;
  /** Why the import needs it, in a few words. */
  why: string;
};

export type TokenInstructions = {
  /** The tool's name, as people know it. */
  name: string;
  /** What the token is called in the tool. */
  tokenLabel: string;
  /** The steps to make the token, in order. */
  steps: readonly string[];
  /** What to tick while making it; empty when the tool asks nothing. */
  permissions: readonly TokenPermission[];
  /**
   * A second value the tool's API needs with the token, when the token does
   * not reveal it: the account the token belongs to.
   */
  account?: {
    label: string;
    /** Where to find it. */
    help: string;
    /** What a valid value looks like; mirrors the server's check. */
    pattern: RegExp;
  };
  /** The tool's own page about these tokens, when known. */
  docsUrl?: string;
};

export const TOKEN_INSTRUCTIONS: Readonly<Record<string, TokenInstructions>> = {
  // DNS providers, so the AI can add a subdomain's record. Checked
  // 2026-11-25 against each provider's token docs (docsUrl).
  cloudflare_api_key: {
    name: 'Cloudflare',
    tokenLabel: 'API token',
    steps: [
      'In Cloudflare, open My Profile, then API Tokens.',
      'Select Create Token, then use the Edit zone DNS template.',
      'Under Zone Resources, choose Specific zone and pick your domain.',
      'Add the read permission listed below, then create the token.',
      'Copy the token right away. Cloudflare shows it only once.',
    ],
    permissions: [
      {
        name: 'Zone · DNS · Edit',
        why: 'Add the record for the subdomain you ask for.',
      },
      {
        name: 'User · User Details · Read',
        why: 'Confirm the token works when you connect it.',
      },
    ],
    docsUrl:
      'https://developers.cloudflare.com/fundamentals/api/get-started/create-token/',
  },
  vercel: {
    name: 'Vercel',
    tokenLabel: 'Access token',
    steps: [
      'In Vercel, open Account Settings, then Tokens.',
      'Create a token with a name you will recognize, such as "Workspace DNS".',
      'For its scope, choose the account or team that owns your domain.',
      'Copy the token right away. Vercel shows it only once.',
    ],
    permissions: [],
    docsUrl: 'https://vercel.com/docs/rest-api#creating-an-access-token',
  },
  digital_ocean: {
    name: 'DigitalOcean',
    tokenLabel: 'Personal access token',
    steps: [
      'In DigitalOcean, open API, then Tokens.',
      'Select Generate New Token and choose Custom Scopes.',
      'Tick only the scopes listed below, then generate the token.',
      'Copy the token right away. DigitalOcean shows it only once.',
    ],
    permissions: [
      { name: 'domain: read', why: 'See the records already on your domain.' },
      {
        name: 'domain: create',
        why: 'Add the record for the subdomain you ask for.',
      },
    ],
    docsUrl:
      'https://docs.digitalocean.com/reference/api/create-personal-access-token/',
  },
  linode: {
    name: 'Linode',
    tokenLabel: 'Personal access token',
    steps: [
      'In Akamai Cloud Manager, open your profile, then API Tokens.',
      'Select Create a Personal Access Token.',
      'Set Domains to Read/Write and every other area to No Access.',
      'Copy the token right away. It is shown only once.',
    ],
    permissions: [
      {
        name: 'Domains: Read/Write',
        why: 'See your domain’s records and add the subdomain’s record.',
      },
    ],
    docsUrl:
      'https://techdocs.akamai.com/linode-api/reference/get-started#personal-access-tokens',
  },
  // GoHighLevel private integrations. Sources, checked 2026-11-10:
  // - Making the token, its one-time display and the Labs switch:
  //   https://marketplace.gohighlevel.com/docs/2021-07-28/Authorization/PrivateIntegrationsToken
  // - Scope names, from each endpoint's security block in the official
  //   OpenAPI specs (contacts.json covers /contacts/, notes and tasks;
  //   opportunities.json covers search and pipelines):
  //   https://github.com/GoHighLevel/highlevel-api-docs/tree/main/apps
  // - Scope list: https://marketplace.gohighlevel.com/docs/Authorization/Scopes
  // The sub-account menu path (Settings, then Private Integrations) and the
  // Location ID under Business Profile come from HighLevel's help center
  // and integration guides; the developer docs only say "settings".
  highlevel_mcp: {
    name: 'GoHighLevel',
    tokenLabel: 'Private integration token',
    steps: [
      'In GoHighLevel, switch to the sub-account you want to bring over.',
      'Open Settings, then Private Integrations. If you do not see it, an admin can turn it on under Settings, then Labs.',
      'Select Create new Integration and give it a name you will recognize, such as "Import".',
      'Tick only the scopes listed below, then create the integration.',
      'Copy the token right away. GoHighLevel shows it only once.',
      'Copy the Location ID from Settings, then Business Profile. It is also the part of the address bar after /location/.',
    ],
    permissions: [
      {
        name: 'contacts.readonly',
        why: 'Read contacts, their tags and custom fields, and their notes and tasks.',
      },
      {
        name: 'opportunities.readonly',
        why: 'Read opportunities and the pipelines and stages they sit in.',
      },
      {
        name: 'users.readonly',
        why: 'Match each record owner to a teammate by email.',
      },
      {
        name: 'businesses.readonly',
        why: 'Read businesses, which become companies.',
      },
      {
        name: 'locations/customFields.readonly',
        why: 'Show custom fields by their names instead of their ids.',
      },
    ],
    account: {
      label: 'Location ID',
      help: 'Settings, then Business Profile. The token works only for this location.',
      pattern: /^[A-Za-z0-9_-]{1,128}$/,
    },
    docsUrl:
      'https://marketplace.gohighlevel.com/docs/2021-07-28/Authorization/PrivateIntegrationsToken',
  },
};

/** How to connect `appSlug` with a token, when it connects that way. */
export function tokenInstructionsFor(
  appSlug: string
): TokenInstructions | undefined {
  return TOKEN_INSTRUCTIONS[appSlug];
}

/**
 * Instructions for a catalog app that connects with a token but has no
 * entry of its own: plain steps that hold for any tool, and no scopes,
 * since which ones it needs depends on what the person wants the agent to
 * do. The provider names any extra field it needs when the token is sent.
 */
export function genericTokenInstructions(name: string): TokenInstructions {
  return {
    name,
    tokenLabel: 'Token',
    steps: [
      `In ${name}, open the settings page for API keys or access tokens.`,
      'Create a new token with a name you will recognize, giving it only the access you want agents to have.',
      'Copy the token and paste it below.',
    ],
    permissions: [],
  };
}

/** How to connect a catalog app that signs in with a pasted token. */
export function catalogTokenInstructions(
  appSlug: string,
  name: string
): TokenInstructions {
  return tokenInstructionsFor(appSlug) ?? genericTokenInstructions(name);
}
