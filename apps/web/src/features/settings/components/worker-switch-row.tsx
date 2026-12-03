import { t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import {
  setWorkerControls,
  useWorkerControlsQuery,
} from '@queries/workers/workers';
import { ToggleSwitch } from '@ui';
import { createSignal, Show } from 'solid-js';
import { SettingsRow } from '../primitives';

/**
 * The team switch for apps that run on their own: off stops every run at
 * once, scheduled or not. Team owners and admins only; screens keep working.
 */
export function WorkerSwitchRow() {
  const controls = useWorkerControlsQuery(() => true);
  const [saving, setSaving] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  async function change(enabled: boolean) {
    setSaving(true);
    setFailed(false);
    const saved = await setWorkerControls({ paused: !enabled });
    setSaving(false);
    if (saved.isErr()) setFailed(true);
  }
  // Hidden where this deployment does not run apps on their own.
  return (
    <Show when={controls.data}>
      <SettingsRow
        label={t('workers.settingsToggle')}
        description={
          <>
            {t('workers.settingsHint')}
            <Show when={failed()}>
              <span role="alert" class="block text-failure">
                {t('workers.settingsFailed')}
              </span>
            </Show>
          </>
        }
      >
        <ToggleSwitch
          size="md"
          label={t('workers.settingsToggle')}
          labelClass="sr-only"
          checked={controls.data ? !controls.data.paused : true}
          disabled={!controls.isSuccess || saving()}
          onChange={(enabled) =>
            fireAndForget(change(enabled), 'worker-switch')
          }
        />
      </SettingsRow>
    </Show>
  );
}
