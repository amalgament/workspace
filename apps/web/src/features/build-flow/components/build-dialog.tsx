import { openChatWithMessage } from '@app/features/chat/ChatWithAgentButton';
import { t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import { ActionDialogShell, Button, Dialog, TextField } from '@ui';
import { cn } from '@ui/utils/classname';
import { createSignal, For } from 'solid-js';
import { BUILD_STARTERS, buildRequest } from '../core/blueprints';

/**
 * "Build something": the person says what they want in their own words, or
 * starts from a blueprint, and the AI answers in chat with a plan to approve.
 */
export function BuildDialog(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [words, setWords] = createSignal('');
  const [picked, setPicked] = createSignal<string>();
  const [starting, setStarting] = createSignal(false);

  const close = (open: boolean) => {
    if (open || starting()) return;
    setWords('');
    setPicked(undefined);
    props.onOpenChange(false);
  };

  const start = async (event: SubmitEvent) => {
    event.preventDefault();
    if (words().trim() === '' || starting()) return;
    setStarting(true);
    try {
      await openChatWithMessage(buildRequest(words()));
    } finally {
      setStarting(false);
    }
    close(false);
  };

  return (
    <Dialog
      open={props.open}
      onOpenChange={close}
      position="center"
      class="w-140 max-w-[calc(100vw-2rem)]"
      visibleScrim
    >
      <ActionDialogShell>
        <form
          class="flex min-h-0 flex-col"
          aria-busy={starting()}
          onSubmit={(event) => fireAndForget(start(event), 'build-flow')}
        >
          <ActionDialogShell.Body>
            <ActionDialogShell.Header>
              <ActionDialogShell.Title>
                {t('create.buildTitle')}
              </ActionDialogShell.Title>
              <ActionDialogShell.Description>
                {t('create.buildDescription')}
              </ActionDialogShell.Description>
            </ActionDialogShell.Header>
            <TextField value={words()} onChange={setWords}>
              <TextField.Label>{t('create.buildWordsLabel')}</TextField.Label>
              <TextField.TextArea
                autoResize
                rows={3}
                placeholder={t('create.buildWordsPlaceholder')}
                readOnly={starting()}
                autofocus
              />
            </TextField>
            <section
              aria-label={t('create.buildStartersLabel')}
              class="flex flex-col gap-2"
            >
              <h3 class="text-xs font-medium text-ink-muted">
                {t('create.buildStartersLabel')}
              </h3>
              <ul class="grid grid-cols-1 gap-2 sm:grid-cols-2">
                <For each={BUILD_STARTERS}>
                  {(starter) => (
                    <li>
                      <button
                        type="button"
                        aria-pressed={picked() === starter.id}
                        class={cn(
                          'flex h-full w-full flex-col gap-0.5 rounded-lg border border-edge-muted p-2.5 text-left hover:bg-hover',
                          picked() === starter.id && 'border-accent'
                        )}
                        onClick={() => {
                          setPicked(starter.id);
                          setWords(starter.prompt);
                        }}
                      >
                        <span class="text-sm font-medium text-ink">
                          {starter.name}
                        </span>
                        <span class="text-xs text-ink-muted">
                          {starter.description}
                        </span>
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </ActionDialogShell.Body>
          <ActionDialogShell.Footer>
            <p class="mr-auto min-w-0 text-xs text-ink-muted">
              {t('create.buildApprovalNote')}
            </p>
            <Button
              type="button"
              variant="ghost"
              disabled={starting()}
              onClick={() => close(false)}
            >
              {t('create.buildCancel')}
            </Button>
            <Button
              type="submit"
              variant="primary"
              disabled={starting() || words().trim() === ''}
            >
              {t('create.buildStart')}
            </Button>
          </ActionDialogShell.Footer>
        </form>
      </ActionDialogShell>
    </Dialog>
  );
}
