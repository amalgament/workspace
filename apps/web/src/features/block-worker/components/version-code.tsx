import { t } from '@app/lib/i18n';
import { useWorkerVersionQuery } from '@queries/workers/workers';
import { Button } from '@ui/components/Button';
import { createSignal, Match, Show, Switch } from 'solid-js';

/**
 * One version's code, loaded only when asked for: what ran in a run, or
 * what a version in the history holds.
 */
export function VersionCode(props: {
  workerId: string;
  version: number;
  initiallyOpen?: boolean;
}) {
  const [open, setOpen] = createSignal(props.initiallyOpen ?? false);
  const query = useWorkerVersionQuery(
    () => props.workerId,
    () => props.version,
    open
  );
  return (
    <div class="flex min-w-0 flex-col gap-2" data-testid="version-code">
      <div class="flex items-center gap-2">
        <span class="text-xs text-ink-muted">
          {t('workers.versionLabel', { version: props.version })}
        </span>
        <Button
          variant="ghost"
          size="sm"
          aria-expanded={open()}
          onClick={() => setOpen((shown) => !shown)}
        >
          {open() ? t('workers.hideCode') : t('workers.showCode')}
        </Button>
      </div>
      <Show when={open()}>
        <p class="text-xs text-ink-muted">{t('workers.codeNote')}</p>
        <Switch>
          <Match when={query.isError}>
            <p role="alert" class="text-xs text-failure">
              {t('workers.codeFailed')}
            </p>
          </Match>
          <Match when={query.data}>
            {(detail) => (
              <pre
                class="max-h-96 overflow-auto rounded-md border border-edge-muted bg-input p-3 font-mono text-xs text-ink"
                data-testid="version-source"
              >
                {detail().source}
              </pre>
            )}
          </Match>
          <Match when={true}>
            <p class="text-xs text-ink-muted">{t('workers.codeLoading')}</p>
          </Match>
        </Switch>
      </Show>
    </div>
  );
}
