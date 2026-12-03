import { t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import MicrophoneSlash from '@icon/system/regular/microphone-slash.svg';
import { Telemetry } from '@macro-inc/observability';

type MicrophoneBlockedSource = 'join' | 'unmute';

let visibleToastId: number | undefined;

/**
 * Once the microphone is denied the browser may not ask again, so a call
 * that can't use it has to say where to turn it back on.
 */
export function showMicrophoneBlockedToast(source: MicrophoneBlockedSource) {
  Telemetry.warn('Call microphone access is blocked', {
    'call.microphone_access.source': source,
    'call.microphone_access.platform': 'web',
  });
  if (visibleToastId !== undefined) toast.dismiss(visibleToastId);

  const toastId = toast.custom(
    {
      title: t('calls.microphoneAccessTitle'),
      icon: MicrophoneSlash,
      color: 'var(--color-failure)',
      titleColor: 'var(--color-failure)',
      dismissLabel: t('common.maybeLater'),
      content: () => (
        <div class="text-xs text-ink-extra-muted">
          {t('calls.microphoneAccessBrowser')}
        </div>
      ),
    },
    {
      duration: 10_000,
      onDismiss: () => {
        if (visibleToastId === toastId) visibleToastId = undefined;
      },
    }
  );
  visibleToastId = toastId;
}
