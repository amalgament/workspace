import { formatLocale, t } from '@app/lib/i18n';
import type { AppsError } from '@service-storage/apps';
import { Button } from '@ui/components/Button';
import { For, Show } from 'solid-js';

export type VersionEntry = {
  version: number;
  note: string;
  createdAt: string;
  current: boolean;
};

/** An app's versions, newest first, each restorable unless it is current. */
export function VersionHistory(props: {
  versions: VersionEntry[];
  canRestore: boolean;
  restoring: number | undefined;
  /** Why the last restore or the history failed, if it did. */
  failed: string | undefined;
  onRestore: (version: number) => void;
  onClose: () => void;
}) {
  return (
    <aside
      class="flex h-full w-72 shrink-0 flex-col border-l border-edge-muted bg-panel"
      aria-label={t('apps.history')}
    >
      <div class="flex items-center justify-between px-3 py-2">
        <h2 class="text-sm font-medium text-ink">{t('apps.history')}</h2>
        <Button variant="ghost" size="sm" onClick={() => props.onClose()}>
          {t('apps.closeHistory')}
        </Button>
      </div>
      <Show when={props.failed}>
        {(message) => (
          <p role="alert" class="px-3 pb-2 text-xs break-words text-failure">
            {message()}
          </p>
        )}
      </Show>
      <ol class="flex min-h-0 flex-col overflow-y-auto">
        <For each={props.versions}>
          {(entry) => (
            <li class="flex items-start justify-between gap-2 border-t border-edge-muted px-3 py-2">
              <div class="min-w-0">
                <p class="text-xs font-medium text-ink">
                  {t('apps.version', { version: entry.version })}
                  <Show when={entry.current}>
                    <span class="ml-2 text-ink-muted">{t('apps.current')}</span>
                  </Show>
                </p>
                <p class="truncate text-xs text-ink-muted" title={entry.note}>
                  {entry.note}
                </p>
                <p class="text-xs text-ink-muted">
                  {new Date(entry.createdAt).toLocaleString(formatLocale())}
                </p>
              </div>
              <Show when={props.canRestore && !entry.current}>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={props.restoring !== undefined}
                  onClick={() => props.onRestore(entry.version)}
                >
                  {props.restoring === entry.version
                    ? t('apps.restoring')
                    : t('apps.restore')}
                </Button>
              </Show>
            </li>
          )}
        </For>
      </ol>
    </aside>
  );
}

/**
 * Why a restore was refused, in words: the database the version uses that
 * the restorer cannot open, the server's reason for any other refusal, or
 * the plain failure.
 */
export function restoreFailure(errors: AppsError[]): string {
  const refused = errors.find((error) => error.refusal !== null);
  if (refused?.refusal === 'data_unavailable')
    return t('apps.restoreNoData', {
      name: refused.database ?? t('apps.consentUnnamed'),
    });
  if (refused?.refusal === 'invalid' && refused.message)
    return t('apps.restoreFailedBecause', { reason: refused.message });
  return t('apps.restoreFailed');
}
