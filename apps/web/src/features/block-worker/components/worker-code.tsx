import { t } from '@app/lib/i18n';
import { Button } from '@ui/components/Button';
import { createSignal, Show } from 'solid-js';

/**
 * The version's code, hidden until asked for: people never need to read it,
 * but anyone allowing it can see exactly what will run as them.
 */
export function WorkerCode(props: { source: string; label: string }) {
  const [open, setOpen] = createSignal(false);
  return (
    <div class="flex min-w-0 flex-col gap-2">
      <div>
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
        <pre
          class="max-h-96 overflow-auto rounded-md border border-edge-muted bg-input p-3 font-mono text-xs text-ink"
          aria-label={props.label}
          data-testid="worker-code"
        >
          {props.source}
        </pre>
      </Show>
    </div>
  );
}
