import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import {
  useSetTeamSupportAccessMutation,
  useTeamSupportAccessQuery,
} from '@queries/team/teams';
import { ToggleSwitch } from '@ui';
import { SettingsCard, SettingsRow, SettingsSection } from './primitives';

/**
 * The team owner's switch for support full access: whether support staff may
 * open everything the team owns. On unless the owner turns it off.
 */
export function TeamSupportAccessSection(props: { teamId: string }) {
  const supportAccess = useTeamSupportAccessQuery(
    () => props.teamId,
    () => true
  );
  const setSupportAccess = useSetTeamSupportAccessMutation({
    onError: () => {
      toast.failure(t('supportAccess.saveFailed'));
    },
  });

  return (
    <SettingsSection title={t('supportAccess.sectionTitle')}>
      <SettingsCard>
        <SettingsRow
          label={t('supportAccess.allowLabel')}
          description={t('supportAccess.allowDescription')}
        >
          <ToggleSwitch
            size="md"
            // On is the default, so it is what shows until the answer loads.
            checked={supportAccess.data?.allowed ?? true}
            disabled={!supportAccess.isSuccess || setSupportAccess.isPending}
            onChange={(allowed) =>
              setSupportAccess.mutate({ teamId: props.teamId, allowed })
            }
          />
        </SettingsRow>
      </SettingsCard>
    </SettingsSection>
  );
}
