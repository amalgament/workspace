import { t } from '@app/lib/i18n';
import { Button } from '@ui/components/Button';

/** Shown in place of an app whose own code failed. */
export function AppCrashed(props: {
  message: string;
  onReload: () => void;
  onOpenHistory?: () => void;
  onAskAi?: () => void;
}) {
  return (
    <div class="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
      <p role="alert" class="text-sm font-medium text-ink">
        {t('apps.crashed')}
      </p>
      <p class="max-w-md text-sm text-ink-muted">{t('apps.crashedHint')}</p>
      <p class="max-w-md break-words font-mono text-xs text-ink-muted">
        {t('apps.errorDetail', { message: props.message })}
      </p>
      <div class="flex flex-wrap justify-center gap-2">
        <Button variant="secondary" size="sm" onClick={() => props.onReload()}>
          {t('apps.reload')}
        </Button>
        {props.onOpenHistory && (
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onOpenHistory?.()}
          >
            {t('apps.history')}
          </Button>
        )}
        {props.onAskAi && (
          <Button variant="primary" size="sm" onClick={() => props.onAskAi?.()}>
            {t('apps.askAi')}
          </Button>
        )}
      </div>
    </div>
  );
}
