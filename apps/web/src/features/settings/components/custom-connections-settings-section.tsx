import { ToggleSwitch } from '@ui';
import { SettingsCard, SettingsRow, SettingsSection } from '../primitives';

/**
 * Whether the team's members may add custom connections, for its owners
 * and admins. Shown only where the workspace lets members add any.
 */
export function CustomConnectionsSettingsSection(props: {
  membersMayCreate: boolean;
  pending: boolean;
  onChange: (membersMayCreate: boolean) => void;
}) {
  return (
    <SettingsSection title="Custom connections">
      <SettingsCard>
        <SettingsRow
          label="Members can add custom connections"
          description="Let every team member connect an outside app with its own login. When off, only admins and the owner can, and an admin always confirms what a connection may do."
          hideDescriptionOnMobile
        >
          <ToggleSwitch
            size="md"
            checked={props.membersMayCreate}
            disabled={props.pending}
            onChange={() => props.onChange(!props.membersMayCreate)}
          />
        </SettingsRow>
      </SettingsCard>
    </SettingsSection>
  );
}
