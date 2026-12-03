import { t } from '@app/lib/i18n';
import XIcon from '@icon/system/regular/x.svg';
import { Button } from '@ui';
import { Show } from 'solid-js';

/** The result of the last run or send, shown under the page heading. */
export function RunNotice(props: {
  summary: string;
  detail?: string;
  onDismiss: () => void;
}) {
  return (
    <div
      role="status"
      class="flex items-start gap-3 rounded-lg border border-edge-muted bg-panel px-4 py-3"
    >
      <div class="flex min-w-0 flex-1 flex-col gap-0.5">
        <span class="text-sm font-medium text-ink">{props.summary}</span>
        <Show when={props.detail}>
          {(detail) => <span class="text-sm text-ink-muted">{detail()}</span>}
        </Show>
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t('prospecting.close')}
        onClick={props.onDismiss}
      >
        <XIcon class="size-3.5 touch:size-6 shrink-0 pointer-events-none" />
      </Button>
    </div>
  );
}
