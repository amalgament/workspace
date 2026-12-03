import { t } from '@app/lib/i18n';
import { Button } from '@ui/components/Button';
import { Show } from 'solid-js';
import { match } from 'ts-pattern';
import type { HostPrompt, HostPrompts } from '../core/host-prompts';

/** A size as the person reads it. */
export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function promptText(prompt: HostPrompt, app: string): string {
  return match(prompt)
    .with({ kind: 'download' }, ({ name, bytes }) =>
      t('apps.promptDownload', { app, name, size: sizeText(bytes) })
    )
    .with({ kind: 'print' }, () => t('apps.promptPrint', { app }))
    .exhaustive();
}

/**
 * The host's own bar above a running app, asking the person before it saves
 * a file or prints for the app. Nothing happens until they choose.
 */
export function HostPromptBar(props: { app: string; prompts: HostPrompts }) {
  return (
    <Show when={props.prompts.current()}>
      {(prompt) => (
        <div
          role="alertdialog"
          aria-label={promptText(prompt(), props.app)}
          class="flex items-center justify-between gap-3 border-b border-edge-muted bg-panel px-3 py-2 text-sm text-ink"
        >
          <span>{promptText(prompt(), props.app)}</span>
          <div class="flex gap-2">
            <Button
              variant="ghost"
              size="sm"
              onClick={() => props.prompts.answer(false)}
            >
              {t('apps.promptCancel')}
            </Button>
            <Button
              variant="primary"
              size="sm"
              onClick={() => props.prompts.answer(true)}
            >
              {prompt().kind === 'print'
                ? t('apps.promptPrintAction')
                : t('apps.promptSave')}
            </Button>
          </div>
        </div>
      )}
    </Show>
  );
}
