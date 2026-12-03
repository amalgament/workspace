import { formatLocale, t } from '@app/lib/i18n';
import type { WorkerVersionSummary } from '@service-agent-harness/workers';
import { Badge } from '@ui/components/Badge';
import { Button } from '@ui/components/Button';
import { For, Show } from 'solid-js';
import { personName } from './person-name';
import { VersionCode } from './version-code';

/** The versions, newest first: who saved each, when, and what it changed. */
export function WorkerVersions(props: {
  workerId: string;
  /** A version to open with its code shown, such as from a link. */
  focused?: number;
  versions: WorkerVersionSummary[];
  canRestore: boolean;
  restoring: number | undefined;
  failed: boolean;
  onRestore: (version: number) => void;
}) {
  return (
    <div class="flex min-w-0 flex-col">
      <Show when={props.failed}>
        <p role="alert" class="px-3 py-2 text-xs text-failure">
          {t('workers.versionsFailed')}
        </p>
      </Show>
      <ol class="flex flex-col">
        <For each={props.versions}>
          {(entry) => (
            <li class="flex items-start justify-between gap-2 border-t border-edge-muted px-3 py-2">
              <div class="min-w-0">
                <p class="flex items-center gap-2 text-xs font-medium text-ink">
                  {t('workers.versionBy', {
                    who: personName(entry.createdBy),
                    date: new Date(entry.createdAt).toLocaleString(
                      formatLocale(),
                      { dateStyle: 'medium', timeStyle: 'short' }
                    ),
                  })}
                  <Show when={entry.current}>
                    <Badge>{t('workers.current')}</Badge>
                  </Show>
                </p>
                <p class="text-xs break-words text-ink-muted">{entry.note}</p>
                <VersionCode
                  workerId={props.workerId}
                  version={entry.version}
                  initiallyOpen={props.focused === entry.version}
                />
              </div>
              <Show when={props.canRestore && !entry.current}>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={props.restoring !== undefined}
                  onClick={() => props.onRestore(entry.version)}
                >
                  {t('workers.restore')}
                </Button>
              </Show>
            </li>
          )}
        </For>
      </ol>
    </div>
  );
}
