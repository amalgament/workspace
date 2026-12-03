import { ListSkeleton } from '@app/components/view-shell/ListSkeleton';
import { t } from '@app/lib/i18n';
import type { Team as TeamSummary } from '@service-auth/generated/schemas/team';
import { Show } from 'solid-js';
import { DomainsSettings } from '../custom-domains/views/domains-settings';
import { SettingsCard, SettingsPage } from './primitives';
import { useTeamViewer } from './Team';

/**
 * Settings → Domains: the hostnames the team serves published apps from.
 * Waits for the viewer's role so admins never see the members' note first.
 */
export function Domains(props: { team: TeamSummary }) {
  const { teamQuery, isAdminOrOwner } = useTeamViewer(() => props.team);
  return (
    <SettingsPage
      title={t('domains.title')}
      description={t('domains.description')}
    >
      <Show
        when={teamQuery.isSuccess}
        fallback={
          <SettingsCard>
            <ListSkeleton.Bar class="m-4 h-4 w-48" />
          </SettingsCard>
        }
      >
        <DomainsSettings teamId={props.team.id} canManage={isAdminOrOwner()} />
      </Show>
    </SettingsPage>
  );
}
