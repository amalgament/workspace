import { SettingsSelect } from '@app/features/settings/components/settings-select';
import { t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import XIcon from '@icon/system/regular/x.svg';
import type { ProspectingCrmRequest } from '@queries/prospecting/prospecting';
import { Button, Dialog, Panel } from '@ui';
import { createSignal, Show } from 'solid-js';
import type { PipelineChoice } from '../queries/pipelines';

const NO_PIPELINE = 'none';
const NEW_PIPELINE = 'new';

/** Sends a list's rows to the CRM, optionally into a pipeline at a stage. */
export function CrmDialog(props: {
  listName: string | undefined;
  pipelines: PipelineChoice[];
  /** People go in only through an existing people pipeline. */
  existingOnly?: boolean;
  pending: boolean;
  onSend: (request: ProspectingCrmRequest) => Promise<boolean>;
  onClose: () => void;
}) {
  const [choice, setChoice] = createSignal(NO_PIPELINE);
  const [newName, setNewName] = createSignal('');
  const [stage, setStage] = createSignal('');
  const [nameMissing, setNameMissing] = createSignal(false);

  const reset = () => {
    setChoice(NO_PIPELINE);
    setNewName('');
    setStage('');
    setNameMissing(false);
  };

  const close = () => {
    if (props.pending) return;
    props.onClose();
    reset();
  };

  const options = () =>
    props.existingOnly
      ? props.pipelines
      : [
          { id: NO_PIPELINE, name: t('prospecting.noPipeline') },
          ...props.pipelines,
          { id: NEW_PIPELINE, name: t('prospecting.newPipeline') },
        ];
  // A people send starts on the first pipeline it can use.
  const picked = () =>
    props.existingOnly && choice() === NO_PIPELINE
      ? (props.pipelines[0]?.id ?? NO_PIPELINE)
      : choice();

  const request = (): ProspectingCrmRequest | undefined => {
    const id = picked();
    const stageName = stage().trim() || undefined;
    if (id === NO_PIPELINE) return props.existingOnly ? undefined : {};
    if (id === NEW_PIPELINE) {
      const name = newName().trim();
      if (!name) return undefined;
      return { pipeline: { kind: 'new', name }, stage: stageName };
    }
    return { pipeline: { kind: 'existing', id }, stage: stageName };
  };

  const submit = async () => {
    if (props.pending) return;
    const body = request();
    if (!body) {
      setNameMissing(true);
      return;
    }
    if (await props.onSend(body)) reset();
  };

  return (
    <Dialog
      open={props.listName !== undefined}
      onOpenChange={(open) => (open ? undefined : close())}
      onEscapeKeyDown={(event) => props.pending && event.preventDefault()}
      position="center"
      class="w-105 max-w-[calc(100vw-2rem)]"
    >
      <Panel depth={2} active class="rounded-xl text-ink">
        <Panel.Header class="px-5">
          <Dialog.Title class="min-w-0 truncate text-sm font-semibold">
            {t('prospecting.crmTitle')}
          </Dialog.Title>
          <div class="ml-auto">
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={t('prospecting.close')}
              disabled={props.pending}
              onClick={close}
            >
              <XIcon class="size-3.5 touch:size-6 shrink-0 pointer-events-none" />
            </Button>
          </div>
        </Panel.Header>
        <Panel.Body class="flex flex-col gap-4 p-5">
          <p class="text-sm text-ink-muted">{t('prospecting.crmBody')}</p>
          <div class="flex flex-col gap-1.5">
            <span class="text-xs font-medium text-ink">
              {t('prospecting.pipeline')}
            </span>
            <SettingsSelect
              label={t('prospecting.pipeline')}
              options={options()}
              value={picked()}
              onChange={(id) => {
                setChoice(id);
                setNameMissing(false);
              }}
            />
          </div>
          <Show when={picked() === NEW_PIPELINE}>
            <label class="flex flex-col gap-1.5">
              <span class="text-xs font-medium text-ink">
                {t('prospecting.pipelineName')}
              </span>
              <input
                value={newName()}
                class="settings-input w-full"
                aria-invalid={nameMissing() ? true : undefined}
                onInput={(event) => {
                  setNewName(event.currentTarget.value);
                  setNameMissing(false);
                }}
              />
              <Show when={nameMissing()}>
                <span class="text-xs text-failure">
                  {t('prospecting.pipelineNameRequired')}
                </span>
              </Show>
            </label>
          </Show>
          <Show when={picked() !== NO_PIPELINE}>
            <label class="flex flex-col gap-1.5">
              <span class="text-xs font-medium text-ink">
                {t('prospecting.stage')}
              </span>
              <input
                value={stage()}
                placeholder={t('prospecting.stagePlaceholder')}
                class="settings-input w-full"
                onInput={(event) => setStage(event.currentTarget.value)}
              />
            </label>
          </Show>
          <div class="flex justify-end gap-2 border-t border-edge-muted pt-4">
            <Button variant="ghost" size="sm" onClick={close}>
              {t('prospecting.cancel')}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={props.pending}
              onClick={() => fireAndForget(submit(), 'prospecting')}
            >
              {props.pending ? t('prospecting.sending') : t('prospecting.send')}
            </Button>
          </div>
        </Panel.Body>
      </Panel>
    </Dialog>
  );
}
