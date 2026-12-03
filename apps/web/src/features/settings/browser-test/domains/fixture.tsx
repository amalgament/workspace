import '@fontsource-variable/inter';
import '../../../../index.css';
import { UserContextProvider } from '@core/context/user';
import { isTouchDevice } from '@core/mobile/isTouchDevice';
import { authKeys } from '@queries/auth/keys';
import { queryClient } from '@queries/client';
import { teamKeys } from '@queries/team/keys';
import type { Team } from '@service-auth/generated/schemas/team';
import type { DomainView } from '@service-storage/custom-domains';
import { QueryClientProvider } from '@tanstack/solid-query';
import { render } from 'solid-js/web';
import { customDomainsKeys } from '../../../custom-domains/queries/keys';
import { macroDarkTheme } from '../../../theme/themes/macro-dark';
import { macroLightTheme } from '../../../theme/themes/macro-light';
import { themeCssVars } from '../../../theme/utils/themeCssVars';
import { Domains } from '../../Domains';

// `?dark` picks the dark theme; `?member` views as a member who cannot
// manage domains; `?domains` lists a live primary and a waiting hostname.
const search = new URLSearchParams(window.location.search);
const dark = search.has('dark');
for (const [key, token] of Object.entries(
  themeCssVars(dark ? macroDarkTheme : macroLightTheme)
))
  document.documentElement.style.setProperty(key, token);
document.documentElement.style.colorScheme = dark ? 'dark' : 'light';
document.documentElement.dataset.themeLight = String(!dark);
document.documentElement.dataset.touchDevice = String(isTouchDevice());

const team: Team = {
  id: 'team-1',
  name: 'Northwind',
  slug: 'northwind',
  owner_id: 'macro|maya@example.com',
  allow_non_admin_invites: true,
  crm_enabled: false,
  enterprise: false,
};
const viewer = search.has('member') ? 'macro|sam@example.com' : team.owner_id;

const domains: DomainView[] = search.has('domains')
  ? [
      {
        hostname: 'tools.example.com',
        state: 'active',
        primary: true,
        ready: true,
        records: [],
        lines: [],
      },
      {
        hostname: 'a-much-longer-hostname-for-internal-apps.example.com',
        state: 'pending',
        primary: false,
        ready: false,
        records: [
          {
            kind: 'CNAME',
            name: 'a-much-longer-hostname-for-internal-apps.example.com',
            value: 'apps.amalgament.example',
          },
          {
            kind: 'TXT',
            name: '_verify.a-much-longer-hostname-for-internal-apps.example.com',
            value: 'verify-0123456789abcdef0123456789abcdef',
          },
        ],
        lines: [],
      },
    ]
  : [];

// Seeded answers stand in for the services; nothing refetches them.
queryClient.setDefaultOptions({
  queries: { staleTime: Number.POSITIVE_INFINITY, retry: false },
});
queryClient.setQueryData(authKeys.userInfo.queryKey, {
  id: viewer,
  email: viewer.replace('macro|', ''),
  authenticated: true,
});
queryClient.setQueryData(teamKeys.detail(team.id).queryKey, {
  team,
  members: [
    { user_id: team.owner_id, role: 'owner' },
    { user_id: 'macro|sam@example.com', role: 'member' },
  ],
});
queryClient.setQueryData(customDomainsKeys.list(team.id).queryKey, domains);
// The waiting hostname's DNS is at Cloudflare, which is not connected.
const connectable = [
  {
    provider: 'cloudflare',
    name: 'Cloudflare',
    appSlug: 'cloudflare_api_key',
  },
  { provider: 'vercel', name: 'Vercel', appSlug: 'vercel' },
  {
    provider: 'digital_ocean',
    name: 'DigitalOcean',
    appSlug: 'digital_ocean',
  },
  { provider: 'linode', name: 'Linode', appSlug: 'linode' },
];
const waiting = domains.find((domain) => domain.state === 'pending');
if (waiting)
  queryClient.setQueryData(
    customDomainsKeys.dnsHost(team.id, waiting.hostname).queryKey,
    {
      hostname: waiting.hostname,
      zone: 'example.com',
      nameservers: ['ada.ns.cloudflare.com'],
      hostName: 'Cloudflare',
      provider: connectable[0],
      connectable,
    }
  );

const root = document.getElementById('root');
if (root)
  render(
    () => (
      <QueryClientProvider client={queryClient}>
        <UserContextProvider>
          <main class="h-dvh bg-panel text-ink">
            <Domains team={team} />
          </main>
        </UserContextProvider>
      </QueryClientProvider>
    ),
    root
  );
