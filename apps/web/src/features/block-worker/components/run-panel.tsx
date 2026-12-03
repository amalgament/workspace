import { t } from '@app/lib/i18n';
import type { WorkerRun } from '@service-agent-harness/workers';
import { Button } from '@ui/components/Button';
import { createSignal, Match, Show, Switch } from 'solid-js';
import { parseInput, runResult } from '../core/runs';
import { DurationText } from './duration-text';

/**
 * Run now, optionally with input. While the run is going it says so; after,
 * one plain line on how it went, with the details in the run history.
 */
export function RunPanel(props: {
  canRun: boolean;
  running: boolean;
  last: WorkerRun | undefined;
  failed: boolean;
  onRun: (input: unknown) => void;
}) {
  const [withInput, setWithInput] = createSignal(false);
  const [text, setText] = createSignal('');
  const [invalid, setInvalid] = createSignal(false);
  const run = () => {
    const parsed = withInput() ? parseInput(text()) : parseInput('');
    if (!parsed.ok) {
      setInvalid(true);
      return;
    }
    setInvalid(false);
    props.onRun(parsed.value);
  };
  const finished = () =>
    props.last && runResult(props.last.status) === 'finished'
      ? props.last
      : undefined;
  return (
    <div class="flex flex-col gap-2" data-testid="run-panel">
      <div class="flex flex-wrap items-center gap-2">
        <Button
          variant="primary"
          size="sm"
          disabled={!props.canRun || props.running}
          onClick={run}
        >
          {t('workers.run')}
        </Button>
        <Show when={!withInput()}>
          <Button
            variant="ghost"
            size="sm"
            disabled={!props.canRun || props.running}
            onClick={() => setWithInput(true)}
          >
            {t('workers.runWithInput')}
          </Button>
        </Show>
        <p class="text-xs text-ink-muted" aria-live="polite">
          <Switch>
            <Match when={props.running}>{t('workers.running')}</Match>
            <Match when={props.failed}>{t('workers.runFailed')}</Match>
            <Match when={finished()}>
              {(last) => (
                <DurationText
                  ms={last().durationMs ?? 0}
                  template="finishedIn"
                />
              )}
            </Match>
            <Match when={props.last}>{t('workers.didNotFinish')}</Match>
            <Match when={!props.canRun}>{t('workers.needsAllow')}</Match>
          </Switch>
        </p>
      </div>
      <Show when={withInput()}>
        <label class="flex flex-col gap-1 text-xs text-ink">
          {t('workers.inputLabel')}
          <textarea
            class="min-h-20 rounded-md border border-edge-muted bg-input p-2 font-mono text-xs text-ink placeholder:text-ink-placeholder"
            value={text()}
            onInput={(event) => {
              setText(event.currentTarget.value);
              setInvalid(false);
            }}
          />
          <span class="text-ink-muted">{t('workers.inputHint')}</span>
        </label>
        <Show when={invalid()}>
          <p role="alert" class="text-xs text-failure">
            {t('workers.inputInvalid')}
          </p>
        </Show>
      </Show>
    </div>
  );
}
