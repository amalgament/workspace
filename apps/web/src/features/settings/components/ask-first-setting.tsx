import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import { fireAndForget } from '@core/util/fireAndForget';
import {
  useAskFirstQuery,
  useSetAskFirstMutation,
} from '@queries/agents/ask-first';
import { ToggleSwitch } from '@ui';
import { SettingsCard, SettingsRow, SettingsSection } from '../primitives';

/** Whether the AI asks before it changes anything; the composer shows the same choice. */
export function AskFirstSetting() {
  const askFirst = useAskFirstQuery();
  const setAskFirst = useSetAskFirstMutation();

  const save = async (enabled: boolean) => {
    try {
      await setAskFirst.mutateAsync(enabled);
    } catch {
      toast.failure(t('agentAskFirst.saveFailed'));
    }
  };

  return (
    <SettingsSection
      title={t('agentAskFirst.title')}
      description={t('agentAskFirst.description')}
    >
      <SettingsCard>
        <SettingsRow
          label={t('agentAskFirst.toggleLabel')}
          description={t('agentAskFirst.toggleDescription')}
        >
          <ToggleSwitch
            size="md"
            label={t('agentAskFirst.toggleLabel')}
            labelClass="sr-only"
            checked={askFirst.isSuccess && askFirst.data.askFirst}
            disabled={!askFirst.isSuccess}
            onChange={(enabled) => {
              if (!askFirst.isSuccess) return;
              fireAndForget(save(enabled), 'ask-first');
            }}
          />
        </SettingsRow>
      </SettingsCard>
    </SettingsSection>
  );
}
